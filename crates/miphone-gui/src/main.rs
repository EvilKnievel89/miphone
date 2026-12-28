//! Graphical front end for the softphone, built with egui.
//!
//! The window only draws state and sends commands; provisioning, SIP and audio run on a
//! tokio runtime in the background and report back through a channel.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod place;
mod agent;
mod available;
mod cat;
mod dog;
mod levels;
mod mark;
mod message;
mod numbers;
mod pet;
mod pictures;
mod popup;
mod settings;
mod statuses;
mod team;
mod theme;
mod widgets;

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use eframe::egui_wgpu::WgpuSetup;
use eframe::wgpu::Backends;
use egui_material_icons::icons::{
    ICON_ADD, ICON_BACKSPACE, ICON_CALL, ICON_CALL_END, ICON_CALL_MADE, ICON_CALL_MISSED, ICON_CALL_RECEIVED, ICON_DELETE, ICON_EDIT, ICON_HISTORY,
    ICON_FILTER_ALT, ICON_GROUPS, ICON_PHONE_FORWARDED, ICON_KEYBOARD_ARROW_DOWN, ICON_LOGOUT, ICON_MIC, ICON_MIC_OFF, ICON_PAUSE, ICON_PEOPLE, ICON_PERSON_ADD, ICON_PLAY_ARROW, ICON_PUBLIC, ICON_REFRESH, ICON_SETTINGS, ICON_SWAP_CALLS,
};
use egui_material_icons::{icon_text, MaterialIcon};
use miphone::carddav;
use miphone::config::{MicollabConfig, SipConfig};
use miphone::cti;
use miphone::lang;
use miphone::busylight::{Busylight, Light};
use miphone::headset::{self, Button, CallLights, Headset};
use miphone::media::{self, AudioCodec, AudioSettings};
use miphone::micollab::{self, Contact, Status};
use miphone::provision;
use miphone::ringtone::{Ringer, Tone};
use miphone::store::{AddressBook, CallRecord, CxLogin, DirectoryCache, PictureCache, Settings, Store, WindowPlace};
use miphone::ua::{self, CallId, CallPhase, CallSnapshot, Command, End, Event, Snapshot};
use miphone::update::{self, Release};
use miphone::wsp::{self, Indicator, Presence, ServerEvent, Watchlist};
use miphone::{tr, trf};
use mark::Mark;
use pet::Pet;
use popup::Corner;
use settings::Section;
use theme::{Palette, Sign, Tile};
use widgets::Widget;
use tokio::sync::mpsc;

/// The debug build has a console window: there it shows the SIP traffic, the provisioning
/// and every status message, like `miphone --verbose`.
const VERBOSE: bool = cfg!(debug_assertions);

/// The audio codecs the user chose by name, shared with the session; `None` leaves the
/// choice to the profile.
type SharedCodecs = Arc<std::sync::Mutex<Option<Vec<String>>>>;

/// Every codec with whether it is used: the used ones in the given order, then the others.
fn codec_rows(names: &[String]) -> Vec<(AudioCodec, bool)> {
    let mut rows: Vec<(AudioCodec, bool)> = Vec::new();
    for codec in names.iter().filter_map(|n| AudioCodec::from_name(n)) {
        if !rows.iter().any(|(c, _)| *c == codec) {
            rows.push((codec, true));
        }
    }
    if rows.is_empty() {
        rows = AudioCodec::DEFAULT.iter().map(|c| (*c, true)).collect();
    }
    for codec in AudioCodec::ALL {
        if !rows.iter().any(|(c, _)| *c == codec) {
            rows.push((codec, false));
        }
    }
    rows
}

/// Writes a line to the console of the debug build, with the time.
fn console(text: &str) {
    if VERBOSE {
        eprintln!("[{}] {text}", chrono::Local::now().format("%H:%M:%S%.3f"));
    }
}

fn main() -> eframe::Result {
    lang::init();
    update::clean_up();
    // Set as soon as there is something to draw with. An error after that is no reason to
    // open a second window.
    let started = Cell::new(false);
    if let Some(graphics) = graphics_in(std::env::args().skip(1)) {
        match run(Some(graphics), &started) {
            Err(eframe::Error::Wgpu(e)) if !started.get() => {
                console(&format!("Nothing to draw with through {graphics:?}, so the choice is left to the program: {e}"));
            }
            result => return result,
        }
    }
    run(None, &started)
}

/// Shows the main window until it is closed. Only the given graphics interfaces are touched;
/// without any, the best one is chosen.
fn run(graphics: Option<Backends>, started: &Cell<bool>) -> eframe::Result {
    let mut options = eframe::NativeOptions {
        // No frame from the system: the window draws its title bar itself, see `title_bar`.
        viewport: egui::ViewportBuilder::default()
            .with_title(window_title())
            .with_decorations(false)
            .with_inner_size([400.0 * UI_SCALE, 660.0 * UI_SCALE])
            .with_min_inner_size(MIN_SIZE)
            .with_icon(window_icon()),
        ..Default::default()
    };
    if let (Some(graphics), WgpuSetup::CreateNew(setup)) = (graphics, &mut options.wgpu_options.wgpu_setup) {
        setup.instance_descriptor.backends = graphics;
    }
    let create = |cc: &eframe::CreationContext<'_>| {
        started.set(true);
        Ok(Box::new(App::new(cc)) as Box<dyn eframe::App>)
    };
    eframe::run_native("miphone", options, Box::new(create))
}

/// The graphics interface named on the command line with `--graphics:<name>`: `dx12`,
/// `vulkan` or `gl`. A name that means nothing on this system counts as none.
fn graphics_in(args: impl Iterator<Item = String>) -> Option<Backends> {
    let named = Backends::from_comma_list(&argument_in(args, "--graphics")?);
    Some(named & eframe::wgpu::Instance::enabled_backend_features()).filter(|usable| !usable.is_empty())
}

/// The title of the main window. The profile is part of it, to tell the windows of several
/// profiles apart.
fn window_title() -> String {
    match profile_argument() {
        Some(profile) => format!("miphone {} – {profile}", env!("CARGO_PKG_VERSION")),
        None => concat!("miphone ", env!("CARGO_PKG_VERSION")).to_string(),
    }
}

/// The profile named on the command line with `--profile:<name>`. Each profile keeps its
/// settings, contacts and history in a folder of its own, so several accounts can be used
/// side by side.
fn profile_argument() -> Option<String> {
    profile_in(std::env::args().skip(1))
}

fn profile_in(args: impl Iterator<Item = String>) -> Option<String> {
    argument_in(args, "--profile")
}

/// The value of the first argument written as `<name>:<value>` or `<name>=<value>`.
fn argument_in(args: impl Iterator<Item = String>, name: &str) -> Option<String> {
    args.into_iter().find_map(|a| a.strip_prefix(name).and_then(|rest| rest.strip_prefix([':', '='])).map(|value| value.trim().to_string()))
}

/// Everything (texts, icons, spacing) is drawn this much larger than egui's default size.
/// The window grows by the same factor, so the layout stays as designed.
const UI_SCALE: f32 = 1.1;

/// The smallest main window: the dial pad just fits below a call.
const MIN_SIZE: [f32; 2] = [360.0 * UI_SCALE, 585.0 * UI_SCALE];

/// The program's icon. It holds a drawing of its own for each usual size.
const ICO: &[u8] = include_bytes!("../../../icon.ico");

/// The icon shown in the taskbar: the largest image of `icon.ico`.
fn window_icon() -> egui::IconData {
    largest_png_in_ico(ICO).and_then(|png| eframe::icon_data::from_png_bytes(png).ok()).unwrap_or_default()
}

/// The images in an ICO file with their width. Entries that point outside the file are left out.
fn images_in_ico(ico: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    let u16_at = |o: usize| Some(u16::from_le_bytes(ico.get(o..o + 2)?.try_into().ok()?));
    let u32_at = move |o: usize| Some(u32::from_le_bytes(ico.get(o..o + 4)?.try_into().ok()?) as usize);
    let count = u16_at(4).unwrap_or(0) as usize;
    (0..count).filter_map(move |i| {
        let entry = 6 + 16 * i;
        // A width of 0 stands for 256.
        let width = match *ico.get(entry)? {
            0 => 256,
            w => w as usize,
        };
        Some((width, ico.get(u32_at(entry + 12)?..)?.get(..u32_at(entry + 8)?)?))
    })
}

/// Finds the biggest PNG-encoded image in an ICO file. Large icon sizes are stored as PNG.
fn largest_png_in_ico(ico: &[u8]) -> Option<&[u8]> {
    images_in_ico(ico).filter(|(_, data)| data.starts_with(b"\x89PNG")).max_by_key(|(width, _)| *width).map(|(_, data)| data)
}

/// The 32-bit bitmap in an ICO file whose width is closest to `width`. The small icon sizes
/// are stored this way.
fn bitmap_in_ico(ico: &[u8], width: usize) -> Option<egui::ColorImage> {
    const HEADER: usize = 40;
    let is_bitmap = |data: &[u8]| data.starts_with(&(HEADER as u32).to_le_bytes()) && data.get(14..16) == Some(&[32, 0]);
    let (width, data) = images_in_ico(ico).filter(|(_, data)| is_bitmap(data)).min_by_key(|(w, _)| w.abs_diff(width))?;
    let pixels = data.get(HEADER..)?.get(..width * width * 4)?;
    // The rows are stored from the bottom up, the colours as blue, green, red.
    let rgba: Vec<u8> = pixels.chunks_exact(width * 4).rev().flat_map(|row| row.chunks_exact(4)).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    Some(egui::ColorImage::from_rgba_unmultiplied([width, width], &rgba))
}

/// Messages from the background session to the window.
enum Backend {
    LoginFailed(String),
    /// A deployment link was redeemed; this is the account to sign in with.
    LinkOpened(provision::LinkedAccount),
    /// The account has several extensions; the user has to pick one.
    ChooseNumber(Vec<provision::Choice>),
    /// `can_switch`: the profile has a second SIP account the user may change over to.
    /// `codecs` is the codec list the profile gives for the account, if it gives one.
    /// `acd`: the user is an agent of the contact center, whose phone has a single line.
    LoggedIn { number: Option<String>, acd: bool, teleworker: bool, can_switch: bool, codecs: Option<Vec<String>> },
    /// The softphone changed over to the other SIP account.
    AccountSwitched { teleworker: bool, codecs: Option<Vec<String>> },
    Ua(Event),
    /// The connection dropped; a new attempt follows.
    ConnectionLost(String),
    /// The softphone signed off and waits for the user to connect it again.
    Offline(End),
    Statuses(Vec<Status>),
    CurrentStatus(Status),
    /// Whether the server takes the user's status from Microsoft Teams.
    StatusFromTeams(bool),
    StatusSettings(statuses::Reply),
    OwnNumbers(numbers::Reply),
    StatusError(String),
    /// The server did not take the user's personal message.
    MessageError(String),
    /// The server's event channel is up; status changes now arrive at once.
    EventChannel,
    Presence(Presence),
    /// More about a ringing call than SIP tells.
    Call(wsp::CallNotice),
    /// What the telephone system reports about a call at one of the user's phones.
    CallEvent(cti::CallEvent),
    /// Whether the server took what was asked for with a call.
    CallControl(Result<(), String>),
    /// The user's name as the server knows it.
    Profile { first_name: String, last_name: String },
    ContactPresence { id: String, presence: Presence },
    /// Result of a directory sync: new or changed contacts, ids of removed ones and the
    /// marker for the next sync. `full` replaces everything known so far.
    Directory { contacts: Vec<Contact>, deleted: Vec<String>, timestamp: serde_json::Value, full: bool },
    Groups(Vec<ContactGroup>),
    DirectoryError(String),
    Picture(pictures::Loaded),
    /// The softphone signed off at the telephone system for good.
    SignedOff,
}

/// What is known about a newer version of the program.
enum UpdateState {
    Unknown,
    /// The user asked to look for one.
    Checking,
    /// There is none.
    Current,
    Available(Release),
    Installing(Release),
    /// It is in place; the program starts again as soon as no call is in the way.
    Restarting,
    /// What went wrong, and the page of the release to get it by hand.
    Failed { error: String, page: Option<String> },
}

/// Results of the background tasks that look for and install updates.
enum UpdateMessage {
    /// `asked`: the user looked for updates, as opposed to the program by itself.
    Checked { result: Result<Option<Release>, String>, asked: bool },
    /// The path of the program to start again.
    Installed(Result<std::path::PathBuf, String>),
}

/// How long the server may take to answer before something else can be asked for.
const CALL_ANSWER: Duration = Duration::from_secs(4);

/// The program looks for updates at its start and then again after this time.
const UPDATE_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// One of the user's contact groups with the ids of its members.
#[derive(Debug, Clone, PartialEq)]
struct ContactGroup {
    name: String,
    members: Vec<String>,
}

/// The window's connections into the background tasks that talk to the MiCollab server.
struct ServerLinks {
    /// Changes of the user's own status.
    choices: mpsc::Receiver<OwnChange>,
    /// Where calls go in the statuses, asked for or changed by the user.
    status_settings: mpsc::Receiver<statuses::Request>,
    /// The user's numbers, asked for or changed by the user.
    own_numbers: mpsc::Receiver<numbers::Request>,
    /// What the telephone system is asked to do with a call.
    call_requests: mpsc::Receiver<cti::Request>,
    /// Contacts whose presence is shown, and the signal that the list changed.
    watchlist: Watchlist,
    watch_changed: mpsc::UnboundedReceiver<()>,
    /// What the encrypted cache already holds: the sync marker and whether there are contacts.
    directory_since: serde_json::Value,
    have_directory: bool,
    /// Asks for another directory sync.
    refresh_directory: mpsc::Receiver<()>,
    /// Contacts whose picture is to be loaded, with the link to it.
    pictures: mpsc::UnboundedReceiver<(String, String)>,
}

/// What the user changes about their own status.
enum OwnChange {
    /// Another status, by its id.
    Status(serde_json::Value),
    /// The personal message; empty to delete it.
    Message(String),
}

/// Sends a message to the window and wakes it up.
#[derive(Clone)]
struct Notifier {
    tx: std_mpsc::Sender<Backend>,
    ctx: egui::Context,
}

impl Notifier {
    fn send(&self, msg: Backend) {
        let _ = self.tx.send(msg);
        self.ctx.request_repaint();
    }
}

/// Holds the server's event channel open and reconnects when it drops.
/// Ends (and signs the session off) when `stop` fires or is dropped.
async fn event_channel(
    login: MicollabConfig,
    password: String,
    client: Arc<micollab::Client>,
    notify: Notifier,
    watchlist: Watchlist,
    mut watch_changed: mpsc::UnboundedReceiver<()>,
    events: mpsc::UnboundedSender<ServerEvent>,
    mut stop: mpsc::Receiver<()>,
) {
    let session_key = wsp::new_session_key();
    let credentials = wsp::Login { server: &login.server, user: &login.user, password: &password, tls_insecure: login.tls_insecure, session_key: &session_key };
    let mut account = None;
    loop {
        let attempt = async {
            if account.is_none() {
                account = Some(client.account().await?);
            }
            wsp::run(&credentials, account.as_ref().expect("set above"), &watchlist, &mut watch_changed, &events, &mut stop).await
        };
        match attempt.await {
            Ok(()) => return,
            Err(e) => notify.send(Backend::StatusError(format!("{e:#}"))),
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(10)) => {}
            _ = stop.recv() => return,
        }
    }
}

/// Keeps the list of presence statuses and the current one up to date and applies the
/// user's choice. Ends when the window drops its end of `choices` (logout).
/// Loads the directory and the user's contact groups, first at login and then whenever
/// asked. With a cache only the changes since the last sync are fetched.
async fn directory(client: Arc<micollab::Client>, notify: Notifier, mut since: serde_json::Value, mut have_cache: bool, mut refresh: mpsc::Receiver<()>) {
    loop {
        let full = !have_cache || since.is_null();
        let sync = async {
            let changes = client.changed_contacts(if full { None } else { Some(&since) }).await?;
            let mut contacts = Vec::with_capacity(changes.modified.len());
            for batch in changes.modified.chunks(50) {
                contacts.extend(client.contacts(batch).await?);
            }
            anyhow::Ok((contacts, changes.deleted, changes.timestamp))
        };
        match sync.await {
            Ok((contacts, deleted, timestamp)) => {
                since = timestamp.clone();
                have_cache = true;
                notify.send(Backend::Directory { contacts, deleted, timestamp, full });
            }
            Err(e) => notify.send(Backend::DirectoryError(format!("{e:#}"))),
        }
        let groups = async {
            let mut groups = Vec::new();
            for group in client.groups().await? {
                let members = client.group_members(&group.id).await?;
                groups.push(ContactGroup { name: group.name, members });
            }
            anyhow::Ok(groups)
        };
        match groups.await {
            Ok(groups) => notify.send(Backend::Groups(groups)),
            Err(e) => notify.send(Backend::DirectoryError(format!("{e:#}"))),
        }
        if refresh.recv().await.is_none() {
            return; // logged out
        }
    }
}

/// Reads and changes where calls go in the statuses, whenever the window asks. Ends when the
/// window drops its end of `requests` (logout).
async fn status_settings(client: Arc<micollab::Client>, notify: Notifier, mut requests: mpsc::Receiver<statuses::Request>) {
    while let Some(request) = requests.recv().await {
        if let statuses::Request::Save { id, routing } = request {
            let saved = client.save_routing(&id, &routing).await.map_err(|e| format!("{e:#}"));
            let failed = saved.is_err();
            notify.send(Backend::StatusSettings(statuses::Reply::Saved(saved)));
            if failed {
                continue;
            }
        }
        let overview = client.status_overview().await.map_err(|e| format!("{e:#}"));
        notify.send(Backend::StatusSettings(statuses::Reply::Loaded(overview)));
    }
}

/// The same for the user's numbers.
async fn own_numbers(client: Arc<micollab::Client>, notify: Notifier, mut requests: mpsc::Receiver<numbers::Request>) {
    use numbers::{Reply, Request};
    while let Some(request) = requests.recv().await {
        let changed = match &request {
            Request::Load => None,
            Request::Add(entry) => Some(client.add_number(entry).await),
            Request::Edit { id, entry } => Some(client.edit_number(id, entry).await),
            Request::Delete(id) => Some(client.delete_number(id).await),
        };
        if let Some(changed) = changed {
            let failed = changed.is_err();
            notify.send(Backend::OwnNumbers(Reply::Changed(changed.map_err(|e| format!("{e:#}")))));
            if failed {
                continue;
            }
        }
        let numbers = client.numbers().await.map_err(|e| format!("{e:#}"));
        notify.send(Backend::OwnNumbers(Reply::Loaded(numbers)));
    }
}

/// Asks the telephone system for what the user wants done with a call. Ends when the window
/// drops its end of `requests` (logout).
async fn call_control(client: Arc<micollab::Client>, notify: Notifier, mut requests: mpsc::Receiver<cti::Request>) {
    while let Some(request) = requests.recv().await {
        let done = client.control_call(&request).await.map_err(|e| format!("{e:#}"));
        notify.send(Backend::CallControl(done));
    }
}

async fn presence(
    login: MicollabConfig,
    password: String,
    client: Arc<micollab::Client>,
    notify: Notifier,
    mut choices: mpsc::Receiver<OwnChange>,
    watchlist: Watchlist,
    watch_changed: mpsc::UnboundedReceiver<()>,
) {
    let (server_tx, mut server_events) = mpsc::unbounded_channel();
    // Dropping `_stop` at the end of this function ends the event channel.
    let (_stop, stop_rx) = mpsc::channel(1);
    tokio::spawn(event_channel(login, password, client.clone(), notify.clone(), watchlist, watch_changed, server_tx, stop_rx));

    if let Ok(account) = client.account().await {
        notify.send(Backend::Profile { first_name: account.first_name, last_name: account.last_name });
    }
    let mut have_list = false;
    let mut have_setting = false;
    // False after an event that already carries everything, so nothing is fetched for it.
    let mut fetch = true;
    loop {
        // Asked first, so that no list is offered that cannot be chosen from. If it fails, the
        // window goes by the current status, and the next round asks again.
        if fetch && !have_setting && let Ok(from_teams) = client.status_from_teams().await {
            have_setting = true;
            notify.send(Backend::StatusFromTeams(from_teams));
        }
        if fetch && !have_list {
            match client.statuses().await {
                Ok(list) => {
                    have_list = true;
                    notify.send(Backend::Statuses(list));
                }
                Err(e) => notify.send(Backend::StatusError(format!("{e:#}"))),
            }
        }
        if fetch {
            match client.current_status().await {
                Ok(status) => notify.send(Backend::CurrentStatus(status)),
                Err(e) => notify.send(Backend::StatusError(format!("{e:#}"))),
            }
        }
        fetch = true;
        tokio::select! {
            // Fallback in case a notification is missed or the event channel is down.
            _ = tokio::time::sleep(Duration::from_secs(60)) => {}
            event = server_events.recv() => match event {
                // The user may have added or renamed statuses, so reload the list as well.
                Some(ServerEvent::StatusChanged) => have_list = false,
                Some(ServerEvent::AdminSettingsChanged) => have_setting = false,
                Some(ServerEvent::Connected) => {
                    notify.send(Backend::EventChannel);
                    have_setting = false; // a change may have been missed
                }
                Some(ServerEvent::Presence(p)) => {
                    notify.send(Backend::Presence(p));
                    fetch = false; // carries the status itself
                }
                Some(ServerEvent::Call(notice)) => {
                    notify.send(Backend::Call(notice));
                    fetch = false;
                }
                Some(ServerEvent::CallEvent(event)) => {
                    notify.send(Backend::CallEvent(event));
                    fetch = false;
                }
                Some(ServerEvent::ContactPresence { id, presence }) => {
                    notify.send(Backend::ContactPresence { id, presence });
                    fetch = false;
                }
                None => {}
            },
            choice = choices.recv() => match choice {
                Some(OwnChange::Status(id)) => {
                    if let Err(e) = client.set_status(&id).await {
                        notify.send(Backend::StatusError(format!("{e:#}")));
                    }
                }
                // Read again afterwards like the status, so the window shows what the server has.
                Some(OwnChange::Message(text)) => {
                    if let Err(e) = client.set_message(&text).await {
                        notify.send(Backend::MessageError(format!("{e:#}")));
                    }
                }
                None => return,
            },
        }
    }
}

/// Logs in to the MiCollab server, downloads the SIP account and runs the softphone until
/// the user logs out. The MiCollab password stays in memory for the session, because the
/// presence status is read and set with it.
async fn session(
    server: String,
    user: String,
    number: Option<String>,
    teleworker: Option<bool>,
    password: String,
    deployment: Option<provision::ConfigAccess>,
    audio: AudioSettings,
    codecs: SharedCodecs,
    notify: Notifier,
    mut cmds: mpsc::Receiver<Command>,
    links: ServerLinks,
    switch_account: Arc<AtomicBool>,
) {
    // Like the Mitel client, drop a trailing "@<server>" from the login name.
    let user = provision::login_name(&server, &user);
    let login = MicollabConfig { server, user, user_agent: None, number, teleworker, tls_insecure: false };
    let fetched = match &deployment {
        Some(access) => provision::fetch_with(access, &login, &password, VERBOSE).await,
        None => provision::fetch(&login, &password, VERBOSE).await,
    };
    let mut profile = match fetched {
        Ok(p) => p,
        Err(e) => {
            return notify.send(match e.downcast_ref::<provision::MultipleDeployments>() {
                Some(several) => Backend::ChooseNumber(several.0.clone()),
                None => Backend::LoginFailed(format!("{e:#}")),
            })
        }
    };
    match micollab::Client::new(&login, &password) {
        Ok(client) => {
            let client = Arc::new(client);
            tokio::spawn(presence(login.clone(), password.clone(), client.clone(), notify.clone(), links.choices, links.watchlist, links.watch_changed));
            tokio::spawn(status_settings(client.clone(), notify.clone(), links.status_settings));
            tokio::spawn(own_numbers(client.clone(), notify.clone(), links.own_numbers));
            tokio::spawn(call_control(client.clone(), notify.clone(), links.call_requests));
            let loaded = notify.clone();
            tokio::spawn(pictures::load(client.clone(), links.pictures, move |picture| loaded.send(Backend::Picture(picture))));
            tokio::spawn(directory(client, notify.clone(), links.directory_since, links.have_directory, links.refresh_directory));
        }
        Err(e) => notify.send(Backend::StatusError(format!("{e:#}"))),
    }
    drop(password);
    let mut cfg = SipConfig { acd: profile.acd, ..SipConfig::default() };
    cfg.use_account(&profile.account);
    notify.send(Backend::LoggedIn { number: profile.number.clone(), acd: profile.acd, teleworker: profile.teleworker, can_switch: profile.other.is_some(), codecs: profile.account.codecs.clone() });

    let (events, mut event_rx) = mpsc::unbounded_channel();
    let forward = notify.clone();
    tokio::spawn(async move {
        while let Some(event) = event_rx.recv().await {
            forward.send(Backend::Ua(event));
        }
    });
    // Signed off, by the user or by the server, until the user connects again.
    let mut offline = false;
    let go_offline = |end: End| {
        // Through the channel of the user agent, so that it comes after what that had to say.
        let _ = events.send(Event::Log(offline_text(end).into()));
        notify.send(Backend::Offline(end));
    };
    loop {
        // The codecs as chosen now: a change while connected reaches the running user agent
        // as a command, but one made while reconnecting would be lost otherwise. Without a
        // choice of the user, those of the profile apply, else the program's default.
        cfg.codecs = codecs.lock().unwrap().clone().or_else(|| profile.account.codecs.clone()).unwrap_or_else(AudioCodec::default_names);
        let quit = if offline {
            let connect = connect_again(&mut cmds).await;
            offline = !connect; // also after changing to the other account
            !connect
        } else {
            match ua::run(&cfg, &profile.account.password, VERBOSE, Some(audio.clone()), &events, &mut cmds).await {
                Ok(End::Quit) => true,
                Ok(end) => {
                    offline = true;
                    go_offline(end);
                    false
                }
                Err(e) => {
                    let via = if profile.teleworker { tr!("Teleworker", "teleworker") } else { tr!("Telefonanlage", "PBX") };
                    notify.send(Backend::ConnectionLost(trf!("Verbindung verloren ({via}): {e:#}", "Connection lost ({via}): {e:#}")));
                    // Wait before reconnecting, but leave at once if the user logs out meanwhile.
                    let cmd = tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(5)) => Some(Command::Connect),
                        cmd = cmds.recv() => cmd,
                    };
                    if matches!(cmd, Some(Command::Disconnect)) {
                        offline = true;
                        go_offline(End::Disconnected);
                    }
                    matches!(cmd, None | Some(Command::Quit))
                }
            }
        };
        if quit {
            // The softphone signed off: either for good or to register with the other account.
            if !(switch_account.swap(false, Ordering::SeqCst) && profile.switch()) {
                notify.send(Backend::SignedOff);
                return;
            }
            cfg.use_account(&profile.account);
            notify.send(Backend::AccountSwitched { teleworker: profile.teleworker, codecs: profile.account.codecs.clone() });
        }
    }
}

/// Waits while the phone is disconnected. False if the user quits instead of connecting.
async fn connect_again(cmds: &mut mpsc::Receiver<Command>) -> bool {
    loop {
        match cmds.recv().await {
            Some(Command::Connect) => return true,
            Some(Command::Quit) | None => return false,
            Some(_) => {} // nothing else can be done without a connection
        }
    }
}

/// What the user is told while the phone is disconnected.
fn offline_text(end: End) -> &'static str {
    match end {
        End::Evicted => tr!("Das Telefon wurde vom Server getrennt, vermutlich durch die Anmeldung eines anderen Clients.", "The server disconnected the phone, probably because another client signed in."),
        End::Disconnected | End::Quit => tr!("Das Telefon ist getrennt.", "The phone is disconnected."),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Phone,
    Contacts,
    History,
    /// The agents of the user's agent groups; only with a login at the contact center.
    Team,
    Settings,
}

#[derive(Default)]
struct LoginForm {
    server: String,
    user: String,
    password: String,
    /// Keep the password (encrypted) and log in automatically at the next start.
    stay_logged_in: bool,
    /// The access to the profile, if the account was set up by link.
    deployment: Option<provision::ConfigAccess>,
    /// The window for signing in with a link, while it is open.
    link: Option<LinkForm>,
    /// Extension to use if the account has several; asked for when needed.
    number: Option<String>,
    /// The user's choice between teleworker and PBX account; `None` follows the profile.
    teleworker: Option<bool>,
    /// Extensions to choose from, while the question is open.
    number_choices: Vec<provision::Choice>,
    error: Option<String>,
    /// A neutral message, e.g. after resetting.
    notice: Option<String>,
    /// The user clicked "Zurücksetzen" and is asked to confirm.
    confirm_reset: bool,
    busy: bool,
}

/// The window for signing in with the deployment link from the mail.
#[derive(Default)]
struct LinkForm {
    text: String,
    /// What was entered is no such link.
    invalid: bool,
}

/// A call that is there now, with what the history needs to know about it later.
struct Tracked {
    id: CallId,
    peer: String,
    incoming: bool,
    started: chrono::DateTime<chrono::Local>,
    connected: Option<Instant>,
    /// Somebody else was connected with this one while it still rang there.
    forwarded: bool,
}

struct HistoryEntry {
    peer: String,
    incoming: bool,
    answered: bool,
    forwarded: bool,
    started: chrono::DateTime<chrono::Local>,
    duration: Option<Duration>,
}

/// Which contacts the contact page lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContactTab {
    /// The corporate directory from the server.
    Company,
    /// The contacts the user created, stored on this computer only.
    Own,
}

/// The choice to sign in automatically at the next start.
fn stay_logged_in(ui: &mut egui::Ui, choice: &mut bool) {
    ui.checkbox(choice, tr!("Angemeldet bleiben", "Stay signed in"))
        .on_hover_text(tr!("Speichert das Kennwort verschlüsselt für dieses Benutzerkonto und meldet beim nächsten Start automatisch an.", "Stores the password encrypted for this user account and signs in automatically at the next start."));
}

/// Kinds of number an own contact can have, in the order of the form. Contacts are stored
/// with these names, whatever the language; `phone_label` gives the name to show.
const OWN_PHONE_LABELS: [&str; 3] = ["Geschäftlich", "Mobil", "Privat"];

/// The kind of a number as shown to the user. Kinds the server names come as they are.
fn phone_label(label: &str) -> &str {
    if lang::german() {
        return label;
    }
    match label {
        "Geschäftlich" => "Business",
        "Mobil" => "Mobile",
        "Privat" => "Home",
        other => other,
    }
}

/// The form for creating or changing one of the user's own contacts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ContactForm {
    /// Id of the contact being changed; empty for a new one.
    id: String,
    first_name: String,
    last_name: String,
    company: String,
    department: String,
    email: String,
    /// Numbers in the order of `OWN_PHONE_LABELS`.
    numbers: [String; 3],
    /// The delete button was clicked once and asks for a second click.
    confirm_delete: bool,
}

impl ContactForm {
    fn edit(contact: &Contact) -> ContactForm {
        let mut numbers: [String; 3] = Default::default();
        for phone in &contact.phones {
            // A number of a kind the form does not know takes the first free field.
            let own_kind = OWN_PHONE_LABELS.iter().position(|label| *label == phone.label).filter(|i| numbers[*i].is_empty());
            if let Some(index) = own_kind.or_else(|| numbers.iter().position(String::is_empty)) {
                numbers[index] = phone.number.clone();
            }
        }
        ContactForm {
            id: contact.id.clone(),
            first_name: contact.first_name.clone(),
            last_name: contact.last_name.clone(),
            company: contact.company.clone(),
            department: contact.department.clone(),
            email: contact.email.clone(),
            numbers,
            confirm_delete: false,
        }
    }

    /// An empty form for a number that is not in the contacts yet.
    fn for_number(number: &str) -> ContactForm {
        let mut form = ContactForm::default();
        // German mobile numbers start with 015, 016 or 017; everything else counts as business.
        let mobile = ["015", "016", "017"].iter().any(|prefix| number_key(number).starts_with(prefix));
        form.numbers[if mobile { 1 } else { 0 }] = number.trim().to_string();
        form
    }

    /// A contact needs a name to be found in the list.
    fn complete(&self) -> bool {
        !self.first_name.trim().is_empty() || !self.last_name.trim().is_empty()
    }

    fn contact(&self) -> Contact {
        let phones = OWN_PHONE_LABELS
            .iter()
            .zip(&self.numbers)
            .filter(|(_, number)| !number.trim().is_empty())
            .map(|(label, number)| micollab::Phone { number: number.trim().to_string(), label: (*label).to_string() })
            .collect();
        Contact {
            id: self.id.clone(),
            first_name: self.first_name.trim().to_string(),
            last_name: self.last_name.trim().to_string(),
            company: self.company.trim().to_string(),
            department: self.department.trim().to_string(),
            email: self.email.trim().to_string(),
            phones,
            presence_id: None,
            picture: None,
        }
    }
}

/// The form for an external address book, in the window of the address books.
#[derive(Default)]
struct BookForm {
    /// Id of the book that is changed; empty for a new one.
    id: String,
    name: String,
    url: String,
    user: String,
    password: String,
}

impl BookForm {
    fn edit(book: &AddressBook) -> BookForm {
        BookForm { id: book.id.clone(), name: book.name.clone(), url: book.url.clone(), user: book.user.clone(), password: book.password.clone() }
    }

    /// The address in full, or nothing if it cannot be one of a CardDAV server. A domain on
    /// its own becomes the place where its server tells where the address books are; if
    /// there is a path, only the `https://` is added.
    fn address(&self) -> Option<String> {
        let typed = self.url.trim();
        if let Some(rest) = typed.strip_prefix("https://") {
            return (!rest.is_empty()).then(|| typed.to_string());
        }
        let (host, path) = typed.split_once('/').unwrap_or((typed, ""));
        // Not another protocol, nor something that is no server, such as an e-mail address.
        if host.is_empty() || host.starts_with(':') || typed.contains("://") || host.contains(|c: char| c.is_whitespace() || c == '@') {
            return None;
        }
        Some(format!("https://{host}/{}", if path.is_empty() { ".well-known/carddav" } else { path }))
    }

    /// Whether the address can be one of a CardDAV server.
    fn complete(&self) -> bool {
        self.address().is_some()
    }

    /// The book as it is saved. It gets a new id, so that nothing loaded for the address
    /// or login it had before is taken for its contents.
    fn book(&self) -> AddressBook {
        let url = self.address().unwrap_or_else(|| self.url.trim().to_string());
        let host = url.trim_start_matches("https://").split(['/', ':']).next().unwrap_or_default().to_string();
        let name = Some(self.name.trim()).filter(|name| !name.is_empty()).map_or(host, str::to_string);
        // Without a user name there is no login, whatever is left in the password field.
        let user = self.user.trim().to_string();
        let password = if user.is_empty() { String::new() } else { self.password.clone() };
        AddressBook { id: AddressBook::new_id(), kind: AddressBook::CARDDAV.into(), name, url, user, password }
    }
}

/// An external address book as downloaded, by its id, or why that failed.
type BookResult = (String, Result<Vec<Contact>, String>);

/// How the download of an external address book went.
enum BookState {
    Loading,
    Loaded,
    Failed(String),
}

/// The least time between two pictures where the processor draws them.
const SOFTWARE_FRAME: Duration = Duration::from_millis(8);

struct App {
    runtime: tokio::runtime::Runtime,
    theme: egui::ThemePreference,
    /// What draws the window: the graphics interface and the adapter behind it.
    renderer: String,
    /// Whether the processor draws the window, for want of a graphics card.
    software: bool,
    /// When the last picture was begun; only kept where the processor draws.
    last_frame: Option<Instant>,
    login: LoginForm,
    /// Channel from the running session; `None` while logged out.
    backend: Option<std_mpsc::Receiver<Backend>>,
    commands: Option<mpsc::Sender<Command>>,
    logged_in: bool,
    number: Option<String>,
    /// The softphone registers through the border gateway rather than directly at the PBX.
    teleworker: bool,
    /// The profile has both accounts and lets the user choose.
    can_switch_account: bool,
    /// Tells the session that the next sign-off is a change of account, not a logout.
    switch_account: Arc<AtomicBool>,
    /// The user's name for the avatar; empty until the server told us.
    user_name: String,
    statuses: Vec<Status>,
    current_status: Option<Status>,
    /// The server takes the status from Microsoft Teams; `None` until it has told.
    status_from_teams: Option<bool>,
    /// Our presence as the server sees it; `None` until the event channel delivered it.
    presence: Option<Presence>,
    own_message: message::OwnMessage,
    status_choice: Option<mpsc::Sender<OwnChange>>,
    status_requests: Option<mpsc::Sender<statuses::Request>>,
    /// The window in which the statuses are managed.
    status_window: bool,
    status_page: statuses::Page,
    number_requests: Option<mpsc::Sender<numbers::Request>>,
    /// The window with the user's numbers.
    numbers_window: bool,
    numbers_page: numbers::Page,
    /// The user is an agent of the contact center: consultation calls go through the server.
    acd: bool,
    /// The calls at the user's phone as the telephone system reports them.
    lines: cti::Lines,
    /// The call to somebody else while the first partner waits; SIP knows nothing of it.
    consulted: Option<Tracked>,
    call_requests: Option<mpsc::Sender<cti::Request>>,
    /// When the server was asked for something it has not answered yet.
    call_asked: Option<Instant>,
    /// The user asked for the two partners to be connected.
    handing_over: bool,
    state: Snapshot,
    status_line: String,
    /// The status line last written to the console of the debug build.
    echoed_status: String,
    /// Dial pad keys typed on the keyboard, with the time until which they are drawn as pressed.
    typed_keys: Vec<(char, f64)>,
    /// When the decimal key of the number pad was pressed, if no other key was since.
    pad_decimal: Option<f64>,
    page: Page,
    settings: settings::View,
    dial: String,
    /// The contacts offered for the number in `dial`, with the number they were looked up for.
    suggestions: Option<(String, Vec<Suggestion>)>,
    /// The number is being entered with the mouse on the dial pad.
    pad_entry: bool,
    /// The 0 that is held down has given its + already.
    plus_given: bool,
    tracked: Vec<Tracked>,
    /// What the area below the dial pad shows.
    widget_below_pad: Widget,
    cat: cat::Cat,
    dog: dog::Dog,
    /// How high the area of the pet was before there was a call; 0 if no pet was to be seen.
    pet_room: f32,
    history: Vec<HistoryEntry>,
    /// Calls missed since the history page was last looked at, shown as a badge on its icon.
    missed_calls: usize,
    audio: AudioSettings,
    /// Every audio codec in the order of the offer, and whether it is used.
    codecs: Vec<(AudioCodec, bool)>,
    /// The user chose the codecs; otherwise they follow the profile or the default.
    codecs_chosen: bool,
    /// The codecs the profile gives for the account in use, known after the login.
    profile_codecs: Option<Vec<String>>,
    /// The user's choice of codecs, for the session when it (re)connects.
    shared_codecs: SharedCodecs,
    /// Output devices the ringtone plays on; none is the system default.
    ring_outputs: Vec<String>,
    ring_tone: Tone,
    /// Volume of the ringtone in percent.
    ring_volume: u8,
    /// The ringtone while it plays, for a call or as a sample in the settings.
    ringer: Option<Ringer>,
    /// The user is listening to the ringtone in the settings.
    ring_preview: bool,
    /// What the title bar of the main window says.
    title: String,
    /// Demo mode shows calls that are not there and does not ring for them.
    demo: bool,
    /// The window is closing: when the user asked for it, and when the softphone had signed
    /// off. Until then a notice is shown instead of a window that seems to hang.
    closing: Option<Instant>,
    signed_off: Option<Instant>,
    /// The phone is disconnected until the user connects it again, and why.
    offline: Option<End>,
    inputs: Vec<String>,
    outputs: Vec<String>,
    /// Encrypted storage; `None` if it could not be opened (then nothing is saved) or after
    /// a reset, until something is saved again.
    store: Option<Store>,
    /// False if the store could not be opened at start; then it is not tried again.
    store_usable: bool,
    /// Password of a login in progress, kept until the server accepted it.
    pending_password: Option<String>,
    /// Password as it is currently stored on disk.
    saved_password: Option<String>,
    /// Demo mode only: show the status menu opened.
    demo_status_menu: bool,
    /// Demo mode only: show the number menu of a contact opened.
    demo_number_menu: bool,
    /// Show contacts as "Last, First" sorted by last name instead of "First Last" sorted by
    /// first name.
    last_name_first: bool,
    /// Where the popup for a call appears; `None` shows none.
    popup_corner: Option<Corner>,
    /// What the popup on the screen shows.
    popup_shown: Option<popup::Content>,
    /// The user closed the popup for the rest of this call.
    popup_closed: bool,
    /// Since when the user works with another program.
    elsewhere_since: Option<Instant>,
    /// That has been so long enough for the popup of a call in progress.
    elsewhere: bool,
    popup_clicked: popup::Clicked,
    /// The popup on its way into its corner.
    popup_slide: Option<popup::Slide>,
    /// Where the main window is and since when, and what of that is stored.
    window_place: Option<(WindowPlace, Instant)>,
    window_stored: Option<WindowPlace>,
    /// The popup is shown as a sample, since then.
    popup_preview: Option<Instant>,
    /// How loud both sides of the call are.
    level_bars: levels::Bars,
    /// The buttons and lights of USB headsets are used for calls.
    headset_enabled: bool,
    /// The connection to the headsets while that is on, with the buttons pressed on them.
    headset: Option<(Headset, std_mpsc::Receiver<Button>)>,
    /// The headsets found, to show in the settings.
    headsets: Vec<String>,
    /// Calls are shown on a presence light, through the program driving it.
    busylight_enabled: bool,
    /// Statuses are shown by signs, not by colours only.
    status_signs: bool,
    /// The connection to that program while that is on.
    busylight: Option<Busylight>,
    /// The program looks for updates by itself.
    update_check: bool,
    /// The version of an update the user does not want to be asked about again.
    skipped_update: Option<String>,
    update: UpdateState,
    /// The window about the update is open.
    update_window: bool,
    update_results: (std_mpsc::Sender<UpdateMessage>, std_mpsc::Receiver<UpdateMessage>),
    last_update_check: Option<Instant>,
    /// The updated program, to be started when this one has closed.
    restart: Option<std::path::PathBuf>,
    /// The corporate directory, sorted by name, and the marker for syncing changes.
    contacts: Vec<Contact>,
    directory_timestamp: serde_json::Value,
    directory_loading: bool,
    /// The contacts the user created, sorted by name.
    own_contacts: Vec<Contact>,
    /// The external address books the user added.
    address_books: Vec<AddressBook>,
    /// What each of them holds, by the id of the book, as last downloaded.
    book_contacts: HashMap<String, Vec<Contact>>,
    /// How the download of each went since the program started, by the id of the book.
    book_states: HashMap<String, BookState>,
    /// The contacts of all external address books, sorted by name. They are not listed; a
    /// search in the company contacts finds them.
    phone_book: Vec<Contact>,
    /// An address book as downloaded in the background, by its id, or why that failed.
    phone_book_results: (std_mpsc::Sender<BookResult>, std_mpsc::Receiver<BookResult>),
    /// The window with the external address books is open.
    books_window: bool,
    /// The address book being added or changed in that window.
    book_form: Option<BookForm>,
    /// Id of the address book whose delete button was clicked once.
    book_delete: Option<String>,
    contact_tab: ContactTab,
    /// The form shown in place of the contact list while a contact is created or changed.
    contact_form: Option<ContactForm>,
    /// Number of a caller who is not in the contacts, offered for saving after the call.
    save_offer: Option<String>,
    groups: Vec<ContactGroup>,
    contact_search: String,
    /// Only the company contacts who are available are listed; this finds them.
    /// Has no effect while something is searched for, see `contacts_page`.
    only_available: bool,
    available_scan: available::Scan,
    /// Index into `groups` of the group shown; `None` shows everyone.
    contact_group: Option<usize>,
    /// Presence of watched contacts by lower-case presence identity.
    contact_presence: HashMap<String, Presence>,
    watchlist: Watchlist,
    watch_signal: Option<mpsc::UnboundedSender<()>>,
    refresh_directory: Option<mpsc::Sender<()>>,
    /// Names of all contacts by dialled digits, to show names instead of bare numbers.
    names_by_number: HashMap<String, String>,
    /// Who of the directory has a picture, by dialled digits: the contact's id and the link.
    pictures_by_number: HashMap<String, (String, String)>,
    pictures: pictures::Pictures,
    /// The picture of the other side of the call for the popup.
    caller_photo: Option<pictures::Photo>,
    /// The login at the contact center as saved, and as it is being entered in the settings.
    cx_login: CxLogin,
    cx_form: agent::Form,
    /// The agent status of the contact center, while there is a login for it.
    agent: agent::Agent,
}

/// How long the window stays open after the softphone signed off, for the rest of the sign-off.
const CLOSE_GRACE: Duration = Duration::from_millis(400);
/// The window closes after this time even if the sign-off got no answer.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

/// The popup does not mute this soon after the call was answered.
const MUTE_GRACE: Duration = Duration::from_millis(600);

/// The popup of a call in progress waits this long after the user left the windows of the
/// program: on the way from one of them to another none has the focus for a moment.
const LEAVE_GRACE: Duration = Duration::from_millis(300);

/// Volume of the ringtone in percent until the user chooses one.
const DEFAULT_RING_VOLUME: u8 = 70;

/// At most this many contacts are listed at once; a search narrows it down.
const CONTACTS_SHOWN: usize = 200;
/// Presence is watched for the first rows of the list only.
const PRESENCE_WATCHED: usize = 60;

/// The digits of a number as they would be dialled, to compare numbers written differently.
fn dial_key(number: &str) -> String {
    number.chars().filter(|c| c.is_ascii_digit() || *c == '+').collect()
}

/// Country code of the numbers the telephone system treats as national.
const COUNTRY_CODE: &str = "49";

/// A number in the one form used to compare it with others. Depending on its
/// configuration the telephone system reports the same national number as `+49 170 ...`,
/// `0049 170 ...` or `00170 ...` (outside line and national prefix), and contacts are
/// written in any of these or simply as `0170 ...`; all become `0170...`.
fn number_key(number: &str) -> String {
    let digits = dial_key(number);
    let national = digits
        .strip_prefix(&format!("+{COUNTRY_CODE}"))
        .or_else(|| digits.strip_prefix(&format!("00{COUNTRY_CODE}")))
        .or_else(|| digits.strip_prefix("00"));
    match national {
        Some(rest) if !rest.is_empty() => format!("0{}", rest.trim_start_matches('0')),
        _ => digits,
    }
}

/// Sorts by the name part that is shown first, then by the other one.
fn sort_contacts(contacts: &mut [Contact], last_name_first: bool) {
    contacts.sort_by_cached_key(|c| {
        let (first, last) = (c.first_name.trim().to_lowercase(), c.last_name.trim().to_lowercase());
        if last_name_first {
            (last, first)
        } else {
            (first, last)
        }
    });
}

fn contact_matches(contact: &Contact, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    // Digits typed are looked for in the numbers as written and in their common form.
    let (digits, key) = (dial_key(needle), number_key(needle));
    [&contact.first_name, &contact.last_name, &contact.company, &contact.department, &contact.email].iter().any(|f| f.to_lowercase().contains(needle))
        || contact.name().to_lowercase().contains(needle)
        || contact.name_last_first().to_lowercase().contains(needle)
        || (!digits.is_empty() && contact.phones.iter().any(|p| dial_key(&p.number).contains(&digits) || number_key(&p.number).contains(&key)))
}

/// The picture of a contact or else the initials on a small card and, if given, the mark of
/// the status in its corner, with a sign if `signs` is set.
fn avatar_widget(ui: &mut egui::Ui, size: f32, photo: Option<&pictures::Photo>, text: &str, mark: Option<Mark>, signs: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let palette = Palette::of(ui);
    let painter = ui.painter();
    if let Some(photo) = photo {
        photo.paint(ui, rect, theme::RADIUS);
    } else {
        painter.rect_filled(rect, theme::RADIUS, palette.accent_tint);
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(size * 0.38), palette.accent);
    }
    if let Some(mark) = mark {
        // A ring in the background colour separates the mark from the avatar.
        let centre = rect.right_bottom() - egui::vec2(size * 0.1, size * 0.1);
        if signs {
            painter.circle_filled(centre, mark::RADIUS + 1.5, ui.visuals().panel_fill);
            mark.draw_sign(ui, centre);
        } else {
            painter.circle_filled(centre, size * 0.2, ui.visuals().panel_fill);
            mark.dot(ui, centre, size * 0.145);
        }
    }
    response
}

/// Marks the avatar of a contact from the phone book as one from outside: a small globe in
/// the corner where the others have their status dot.
fn external_badge(ui: &egui::Ui, avatar: egui::Rect) {
    let size = avatar.width();
    let centre = avatar.right_bottom() - egui::vec2(size * 0.1, size * 0.1);
    ui.painter().circle_filled(centre, size * 0.22, ui.visuals().panel_fill);
    theme::icon_at(ui, centre, ICON_PUBLIC, size * 0.44, ui.visuals().text_color());
}

/// How many calls of the stored history are shown.
const HISTORY_SHOWN: usize = 500;

fn theme_name(theme: egui::ThemePreference) -> &'static str {
    match theme {
        egui::ThemePreference::Light => "light",
        egui::ThemePreference::Dark => "dark",
        egui::ThemePreference::System => "system",
    }
}

fn theme_from_name(name: &str) -> egui::ThemePreference {
    match name {
        "light" => egui::ThemePreference::Light,
        "dark" => egui::ThemePreference::Dark,
        _ => egui::ThemePreference::System,
    }
}

impl HistoryEntry {
    fn from_record(r: CallRecord) -> HistoryEntry {
        let started = chrono::DateTime::from_timestamp(r.started, 0).unwrap_or_default().with_timezone(&chrono::Local);
        HistoryEntry { peer: r.peer, incoming: r.incoming, answered: r.answered, forwarded: r.forwarded, started, duration: r.duration_secs.map(Duration::from_secs) }
    }

    fn to_record(&self) -> CallRecord {
        CallRecord {
            peer: self.peer.clone(),
            incoming: self.incoming,
            answered: self.answered,
            forwarded: self.forwarded,
            started: self.started.timestamp(),
            duration_secs: self.duration.map(|d| d.as_secs()),
        }
    }

    /// The icon, name and colour for what became of the call.
    fn kind(&self, ui: &egui::Ui) -> (MaterialIcon, &'static str, egui::Color32) {
        match (self.incoming, self.answered) {
            (true, true) => (ICON_CALL_RECEIVED, tr!("Eingehend", "Incoming"), ui.visuals().text_color()),
            (true, false) => (ICON_CALL_MISSED, tr!("Verpasst", "Missed"), ui.visuals().error_fg_color),
            (false, true) => (ICON_CALL_MADE, tr!("Ausgehend", "Outgoing"), ui.visuals().text_color()),
            (false, false) if self.forwarded => (ICON_PHONE_FORWARDED, tr!("Weitergeleitet", "Forwarded"), ui.visuals().text_color()),
            (false, false) => (ICON_CALL_MADE, tr!("Nicht erreicht", "Not reached"), ui.visuals().weak_text_color()),
        }
    }
}

/// How long the main window has to stay as it is until its place is stored.
const WINDOW_SETTLED: Duration = Duration::from_secs(1);

/// How long a dial pad key stays drawn as pressed after its digit was typed, in seconds.
const KEY_FLASH: f64 = 0.025;

/// The decimal key of the number pad pressed twice within this many seconds empties the number.
const DOUBLE_PRESS: f64 = 0.5;

/// Whether this is the decimal key of the number pad, a comma or a point depending on the
/// layout. egui knows no physical key for it, unlike for the comma and the point next to the
/// letters.
fn is_pad_decimal(key: egui::Key, physical: Option<egui::Key>) -> bool {
    matches!(key, egui::Key::Comma | egui::Key::Period) && physical.is_none()
}

/// The 0 of the dial pad gives a + when it is held down this long, in seconds.
const PLUS_HOLD: f64 = 0.5;

/// The keys of the dial pad with the letters on them.
const KEYS: [[(char, &str); 3]; 4] = [
    [('1', ""), ('2', "ABC"), ('3', "DEF")],
    [('4', "GHI"), ('5', "JKL"), ('6', "MNO")],
    [('7', "PQRS"), ('8', "TUV"), ('9', "WXYZ")],
    [('*', ""), ('0', "+"), ('#', "")],
];
/// Size of a key, when the window is high enough, and the gap between two of them.
const KEY_SIZE: egui::Vec2 = egui::vec2(82.0, 58.0);
const KEY_GAP: f32 = 8.0;
/// Width of the dial pad, the number above it and the card of a call.
const PAD_WIDTH: f32 = 3.0 * KEY_SIZE.x + 2.0 * KEY_GAP;
const DIAL_HEIGHT: f32 = 56.0;
/// The widget below the dial pad: its distance from what is above it, and one call in it.
const WIDGET_GAP: f32 = 14.0;
const WIDGET_ROW: f32 = 25.0;

/// A contact offered for the number being dialled.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Suggestion {
    name: String,
    number: String,
}

/// At most this many contacts are offered while dialling.
const SUGGESTIONS_SHOWN: usize = 3;

/// The contacts with a number that begins with what was typed, at least three digits of it.
/// Of several contacts with the same number the first one counts.
fn suggestions<'a>(contacts: impl Iterator<Item = &'a Contact>, typed: &str) -> Vec<Suggestion> {
    let (digits, key) = (dial_key(typed), number_key(typed));
    if digits.len() < 3 {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    contacts
        .filter(|contact| !contact.name().is_empty())
        .flat_map(|contact| contact.phones.iter().map(move |phone| (contact, phone)))
        .filter(|(_, phone)| dial_key(&phone.number).starts_with(&digits) || number_key(&phone.number).starts_with(&key))
        .filter(|(_, phone)| seen.insert(number_key(&phone.number)))
        .take(SUGGESTIONS_SHOWN)
        .map(|(contact, phone)| Suggestion { name: contact.name(), number: phone.number.clone() })
        .collect()
}

impl App {
    /// The program as it starts, with the settings and data of the user.
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut app = App::empty(cc);
        (app.inputs, app.outputs) = media::list_devices();
        app.headsets = headset::describe();
        // `--demo[=dial|recent|cat|dog|bark|call|consult|dialing|incoming|queue|history|settings|ringing|audio|connection|general|status|teams|offline|managestatus|editstatus|mynumbers|editnumber|contacts|available|numbers|own|newcontact|savenumber|books|newbook|missed|closing|login|link|reset]` shows the main window with sample data
        // and without any network connection, for working on the layout; `--theme=light` or
        // `dark` shows it in that mode, `--popup=top-left` etc. the popup of a call in that corner,
        // `--signs=on` the statuses with signs.
        match std::env::args().find_map(|a| a.strip_prefix("--demo").map(str::to_string)) {
            Some(demo) => {
                app.enter_demo(demo.trim_start_matches('='));
                app.theme = theme_from_name(&argument_in(std::env::args().skip(1), "--theme").unwrap_or_default());
                cc.egui_ctx.set_theme(app.theme);
                app.popup_corner = popup::from_setting(argument_in(std::env::args().skip(1), "--popup").as_deref());
                app.status_signs = argument_in(std::env::args().skip(1), "--signs").as_deref() == Some("on");
            }
            None => {
                app.restore(&cc.egui_ctx);
                app.window_stored = app.store.as_ref().and_then(Store::load_window);
                if let (Some(window), Some(place)) = (cc.winit_window(), app.window_stored) {
                    place::restore(window, place);
                    app.window_place = Some((place, Instant::now()));
                }
                app.load_address_books(&cc.egui_ctx);
            }
        }
        app
    }

    /// The program without any data, and without a place to store some. It does not look for
    /// devices either: the tests run in threads that end, and what the sound system sets up in
    /// the first one may no longer be safe to use in those that follow.
    fn empty(cc: &eframe::CreationContext<'_>) -> Self {
        let theme = egui::ThemePreference::System;
        cc.egui_ctx.set_theme(theme);
        theme::install(&cc.egui_ctx);
        cc.egui_ctx.set_zoom_factor(UI_SCALE);
        let adapter = cc.wgpu_render_state.as_ref().map(|state| state.adapter.get_info());
        // Without a graphics card (as in most Remote Desktop sessions) every picture is computed
        // by the processor and sent over the line. A fade takes a dozen of them, so there are none.
        let software = adapter.as_ref().is_some_and(|info| info.device_type == eframe::wgpu::DeviceType::Cpu);
        if software {
            cc.egui_ctx.all_styles_mut(|style| style.animation_time = 0.0);
        }
        let renderer = adapter.map_or_else(|| "?".to_string(), |info| format!("{:?}, {} ({:?})", info.backend, info.name, info.device_type));
        App {
            renderer,
            software,
            last_frame: None,
            runtime: tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime"),
            theme,
            login: LoginForm::default(),
            backend: None,
            commands: None,
            logged_in: false,
            number: None,
            teleworker: false,
            can_switch_account: false,
            switch_account: Arc::new(AtomicBool::new(false)),
            user_name: String::new(),
            statuses: Vec::new(),
            current_status: None,
            status_from_teams: None,
            presence: None,
            own_message: Default::default(),
            status_choice: None,
            status_requests: None,
            status_window: false,
            status_page: Default::default(),
            number_requests: None,
            acd: false,
            lines: Default::default(),
            consulted: None,
            call_requests: None,
            call_asked: None,
            handing_over: false,
            numbers_window: false,
            numbers_page: Default::default(),
            state: Snapshot::default(),
            status_line: String::new(),
            echoed_status: String::new(),
            typed_keys: Vec::new(),
            pad_decimal: None,
            page: Page::Phone,
            settings: settings::View::default(),
            dial: String::new(),
            suggestions: None,
            pad_entry: false,
            plus_given: false,
            tracked: Vec::new(),
            widget_below_pad: Widget::default(),
            cat: Default::default(),
            dog: Default::default(),
            pet_room: 0.0,
            history: Vec::new(),
            missed_calls: 0,
            audio: AudioSettings::default(),
            codecs: codec_rows(&AudioCodec::default_names()),
            codecs_chosen: false,
            profile_codecs: None,
            shared_codecs: SharedCodecs::default(),
            ring_outputs: Vec::new(),
            ring_tone: Tone::default(),
            ring_volume: DEFAULT_RING_VOLUME,
            ringer: None,
            ring_preview: false,
            title: window_title(),
            demo: false,
            closing: None,
            signed_off: None,
            offline: None,
            inputs: Vec::new(),
            outputs: Vec::new(),
            store: None,
            store_usable: false,
            pending_password: None,
            saved_password: None,
            demo_status_menu: false,
            demo_number_menu: false,
            last_name_first: false,
            popup_corner: Some(Corner::default()),
            popup_shown: None,
            popup_closed: false,
            elsewhere_since: None,
            elsewhere: false,
            popup_clicked: popup::Clicked::default(),
            popup_slide: None,
            popup_preview: None,
            level_bars: Default::default(),
            window_place: None,
            window_stored: None,
            headset_enabled: false,
            headset: None,
            headsets: Vec::new(),
            busylight_enabled: false,
            status_signs: false,
            busylight: None,
            update_check: true,
            skipped_update: None,
            update: UpdateState::Unknown,
            update_window: false,
            update_results: std_mpsc::channel(),
            last_update_check: None,
            restart: None,
            contacts: Vec::new(),
            directory_timestamp: serde_json::Value::Null,
            directory_loading: false,
            own_contacts: Vec::new(),
            address_books: Vec::new(),
            book_contacts: HashMap::new(),
            book_states: HashMap::new(),
            phone_book: Vec::new(),
            phone_book_results: std_mpsc::channel(),
            books_window: false,
            book_form: None,
            book_delete: None,
            contact_tab: ContactTab::Company,
            contact_form: None,
            save_offer: None,
            groups: Vec::new(),
            contact_search: String::new(),
            only_available: false,
            available_scan: Default::default(),
            contact_group: None,
            contact_presence: HashMap::new(),
            watchlist: Watchlist::default(),
            watch_signal: None,
            refresh_directory: None,
            names_by_number: HashMap::new(),
            pictures_by_number: HashMap::new(),
            pictures: Default::default(),
            caller_photo: None,
            cx_login: CxLogin::default(),
            cx_form: agent::Form::default(),
            agent: agent::Agent::default(),
        }
    }

    /// Loads settings and history from the encrypted store and logs in if the user chose to stay logged in.
    fn restore(&mut self, ctx: &egui::Context) {
        let store = match Store::open(profile_argument().as_deref()) {
            Ok(store) => store,
            Err(e) => {
                self.login.error = Some(trf!("Gespeicherte Daten sind nicht verfügbar, es wird nichts gespeichert: {e:#}", "Saved data is not available, nothing will be saved: {e:#}"));
                return;
            }
        };
        let settings = store.load_settings();
        self.theme = theme_from_name(&settings.theme);
        ctx.set_theme(self.theme);
        {
            let mut devices = self.audio.lock().unwrap();
            devices.input = settings.audio_input;
            devices.output = settings.audio_output;
            devices.noise_suppression = settings.noise_suppression.unwrap_or(true);
            devices.compressor = settings.compressor.unwrap_or(false);
        }
        match settings.codecs {
            Some(names) => self.choose_codecs(codec_rows(&names)),
            None => self.automatic_codecs_again(),
        }
        self.login.server = settings.server;
        self.login.user = settings.user;
        self.login.stay_logged_in = settings.stay_logged_in;
        self.login.deployment = settings.deployment;
        self.login.number = settings.number;
        self.login.teleworker = settings.teleworker;
        self.saved_password = settings.password;
        self.last_name_first = settings.last_name_first;
        self.widget_below_pad = Widget::from_setting(&settings.widget_below_pad);
        self.popup_corner = popup::from_setting(settings.call_popup.as_deref());
        self.headset_enabled = settings.headset.unwrap_or(false);
        self.busylight_enabled = settings.busylight.unwrap_or(false);
        self.status_signs = settings.status_signs;
        self.update_check = settings.update_check.unwrap_or(true);
        self.skipped_update = settings.skipped_update;
        self.address_books = settings.address_books;
        self.cx_form = agent::Form::of(&settings.cx);
        self.cx_login = settings.cx;
        self.ring_outputs = settings.ring_outputs;
        self.ring_tone = Tone::from_setting(&settings.ringtone);
        self.ring_volume = settings.ring_volume.unwrap_or(DEFAULT_RING_VOLUME).min(100);
        self.history = store.recent_calls(HISTORY_SHOWN).unwrap_or_default().into_iter().map(HistoryEntry::from_record).collect();
        self.set_own_contacts(store.own_contacts().unwrap_or_default());
        self.store = Some(store);
        self.store_usable = true;
        if let (true, Some(password)) = (self.login.stay_logged_in, self.saved_password.clone()) {
            if !self.login.server.is_empty() && !self.login.user.is_empty() {
                self.login.password = password;
                self.start_login(ctx);
            }
        }
    }

    /// Starts with the external address books as last downloaded and downloads them anew in
    /// the background.
    fn load_address_books(&mut self, ctx: &egui::Context) {
        let caches = self.store.as_ref().map(Store::load_address_books).unwrap_or_default();
        self.book_contacts = caches.into_iter().filter(|cache| self.address_books.iter().any(|book| book.id == cache.owner)).map(|cache| (cache.owner, cache.contacts)).collect();
        self.merge_address_books();
        for book in self.address_books.clone() {
            self.download_address_book(ctx, &book);
        }
    }

    /// Downloads one external address book in the background.
    fn download_address_book(&mut self, ctx: &egui::Context, book: &AddressBook) {
        if self.demo {
            return;
        }
        self.book_states.insert(book.id.clone(), BookState::Loading);
        let (tx, ctx, book) = (self.phone_book_results.0.clone(), ctx.clone(), book.clone());
        self.runtime.spawn(async move {
            let _ = tx.send((book.id.clone(), carddav::fetch(&book.url, book.login()).await.map_err(|e| format!("{e:#}"))));
            ctx.request_repaint();
        });
    }

    /// Takes in the address books whose download is through and stores them encrypted.
    fn update_address_books(&mut self) {
        while let Ok((id, result)) = self.phone_book_results.1.try_recv() {
            // A book that was removed or changed in the meantime is of no use any more.
            let Some(name) = self.address_books.iter().find(|book| book.id == id).map(|book| book.name.clone()) else { continue };
            match result {
                Ok(contacts) => {
                    self.status_line = trf!("Adressbuch „{name}“ geladen: {} Kontakte.", "Address book \"{name}\" loaded: {} contacts.", contacts.len());
                    self.book_contacts.insert(id.clone(), contacts);
                    self.book_states.insert(id, BookState::Loaded);
                    self.merge_address_books();
                    self.save_address_books();
                }
                // What was loaded the last time stays in use.
                Err(error) => {
                    self.status_line = trf!("Adressbuch „{name}“: {error}", "Address book \"{name}\": {error}");
                    self.book_states.insert(id, BookState::Failed(error));
                }
            }
        }
    }

    /// Puts the contacts of all external address books together. One that is in several of
    /// them is taken from the first.
    fn merge_address_books(&mut self) {
        let mut seen = std::collections::HashSet::new();
        let books = self.address_books.iter().filter_map(|book| self.book_contacts.get(&book.id));
        let contacts = books.flatten().filter(|contact| seen.insert(contact.id.as_str())).cloned().collect();
        self.set_phone_book(contacts);
    }

    /// Stores what the external address books hold, for the next start.
    fn save_address_books(&mut self) {
        self.ensure_store();
        let cache = |book: &AddressBook| self.book_contacts.get(&book.id).map(|contacts| DirectoryCache { owner: book.id.clone(), timestamp: serde_json::Value::Null, contacts: contacts.clone(), with_pictures: false });
        let caches: Vec<DirectoryCache> = self.address_books.iter().filter_map(cache).collect();
        if let Some(Err(e)) = self.store.as_ref().map(|s| s.save_address_books(&caches)) {
            self.status_line = trf!("Adressbücher konnten nicht gespeichert werden: {e:#}", "The address books could not be saved: {e:#}");
        }
    }

    /// Adds the address book of the form, or puts it in the place of the one it changes.
    fn save_book_form(&mut self, ctx: &egui::Context) {
        let Some(form) = self.book_form.take() else { return };
        let book = form.book();
        match self.address_books.iter_mut().find(|known| known.id == form.id) {
            Some(known) => {
                // Only another name leaves what was loaded as it is.
                if (&known.url, &known.user, &known.password) == (&book.url, &book.user, &book.password) {
                    known.name = book.name;
                    self.persist();
                    return;
                }
                self.book_contacts.remove(&known.id);
                self.book_states.remove(&known.id);
                *known = book.clone();
            }
            None => self.address_books.push(book.clone()),
        }
        self.persist();
        self.merge_address_books();
        self.save_address_books();
        self.download_address_book(ctx, &book);
    }

    fn delete_address_book(&mut self, id: &str) {
        self.address_books.retain(|book| book.id != id);
        self.book_contacts.remove(id);
        self.book_states.remove(id);
        self.persist();
        self.merge_address_books();
        self.save_address_books();
    }

    /// The window of the external address books: a native window of its own beside the
    /// main one.
    fn books_window(&mut self, ctx: &egui::Context) {
        if !self.books_window {
            return;
        }
        let title = tr!("Externe Adressbücher – miphone", "External address books – miphone");
        let window = egui::ViewportId::from_hash_of("address_books");
        let builder = egui::ViewportBuilder::default()
            .with_title(title)
            .with_decorations(false)
            .with_visible(is_drawn(ctx, window))
            .with_inner_size([760.0, 400.0 + TITLE_BAR_HEIGHT])
            .with_min_inner_size([520.0, 260.0 + TITLE_BAR_HEIGHT])
            .with_icon(window_icon());
        ctx.show_viewport_immediate(window, builder, |ui, _class| {
            title_bar(ui, title);
            window_edges(ui.ctx());
            egui::CentralPanel::default().show(ui, |ui| {
                if self.book_form.is_some() {
                    self.book_form_page(ui);
                } else {
                    self.books_table(ui);
                }
            });
            if ui.ctx().input(|input| input.viewport().close_requested()) {
                (self.books_window, self.book_form, self.book_delete) = (false, None, None);
            }
        });
    }

    /// The window in which the user sets where calls go in each status.
    fn statuses_window(&mut self, ctx: &egui::Context) {
        if !self.status_window {
            return;
        }
        let title = tr!("Status verwalten – miphone", "Manage status – miphone");
        let window = egui::ViewportId::from_hash_of("statuses");
        let builder = egui::ViewportBuilder::default()
            .with_title(title)
            .with_decorations(false)
            .with_visible(is_drawn(ctx, window))
            .with_inner_size([440.0, 520.0 + TITLE_BAR_HEIGHT])
            .with_min_inner_size([340.0, 320.0 + TITLE_BAR_HEIGHT])
            .with_icon(window_icon());
        ctx.show_viewport_immediate(window, builder, |ui, _class| {
            title_bar(ui, title);
            window_edges(ui.ctx());
            let teams = self.teams_manages_status();
            let request = egui::CentralPanel::default().show(ui, |ui| self.status_page.show(ui, teams)).inner;
            if let Some(request) = request {
                self.request_statuses(request);
            }
            if ui.ctx().input(|input| input.viewport().close_requested()) {
                self.status_window = false;
            }
        });
    }

    fn request_statuses(&mut self, request: statuses::Request) {
        if !self.status_requests.as_ref().is_some_and(|tx| tx.try_send(request).is_ok()) {
            self.status_page.not_connected();
        }
    }

    /// The window with the user's numbers.
    fn own_numbers_window(&mut self, ctx: &egui::Context) {
        if !self.numbers_window {
            return;
        }
        let title = tr!("Meine Nummern – miphone", "My numbers – miphone");
        let window = egui::ViewportId::from_hash_of("own_numbers");
        let builder = egui::ViewportBuilder::default()
            .with_title(title)
            .with_decorations(false)
            .with_visible(is_drawn(ctx, window))
            .with_inner_size([440.0, 520.0 + TITLE_BAR_HEIGHT])
            .with_min_inner_size([340.0, 360.0 + TITLE_BAR_HEIGHT])
            .with_icon(window_icon());
        ctx.show_viewport_immediate(window, builder, |ui, _class| {
            title_bar(ui, title);
            window_edges(ui.ctx());
            let request = egui::CentralPanel::default().show(ui, |ui| self.numbers_page.show(ui)).inner;
            if let Some(request) = request {
                self.request_numbers(request);
            }
            if ui.ctx().input(|input| input.viewport().close_requested()) {
                self.numbers_window = false;
            }
        });
    }

    fn request_numbers(&mut self, request: numbers::Request) {
        if !self.number_requests.as_ref().is_some_and(|tx| tx.try_send(request).is_ok()) {
            self.numbers_page.not_connected();
        }
    }

    /// The external address books as a table, with what can be done with each.
    fn books_table(&mut self, ui: &mut egui::Ui) {
        let (mut reload, mut edit, mut delete) = (None, None, None);
        ui.horizontal(|ui| {
            ui.heading(tr!("Externe Adressbücher", "External address books"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // The kinds of address book there are; so far one.
                ui.menu_button(tr!("Hinzufügen", "Add"), |ui| {
                    if ui.button("CardDAV").clicked() {
                        self.book_form = Some(BookForm::default());
                        self.book_delete = None;
                    }
                });
            });
        });
        ui.label(egui::RichText::new(tr!("Ihre Kontakte stehen nicht in der Kontaktliste. Die Suche in den Firmenkontakten findet sie, und Anrufer bekommen ihre Namen.", "Their contacts are not in the contact list. The search in the company contacts finds them, and callers get their names.")).weak().small());
        ui.add_space(10.0);
        if self.address_books.is_empty() {
            ui.label(tr!("Noch kein Adressbuch eingerichtet.", "No address book set up yet."));
            return;
        }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            // The columns share the width of the window: the name and above all the address
            // take what the others leave.
            let gap = 12.0;
            let (kind, state, actions) = (62.0, 104.0, 108.0);
            let rest = (ui.available_width() - kind - state - actions - 4.0 * gap - 12.0).max(160.0);
            let name = (rest * 0.3).clamp(60.0, 220.0);
            let widths = [name, kind, rest - name, state, actions];
            let row = |ui: &mut egui::Ui, striped: bool, cells: &mut dyn FnMut(usize, &mut egui::Ui)| {
                let background = ui.painter().add(egui::Shape::Noop);
                let line = ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (column, width) in widths.into_iter().enumerate() {
                        ui.add_space(if column == 0 { 6.0 } else { gap });
                        let layout = if column == 4 { egui::Layout::right_to_left(egui::Align::Center) } else { egui::Layout::left_to_right(egui::Align::Center) };
                        ui.allocate_ui_with_layout(egui::vec2(width, 28.0), layout, |ui| {
                            ui.set_min_size(egui::vec2(width, 28.0));
                            ui.set_max_width(width);
                            ui.spacing_mut().item_spacing.x = 6.0;
                            cells(column, ui);
                        });
                    }
                });
                if striped {
                    let rect = line.response.rect.with_max_x(line.response.rect.left() + widths.iter().sum::<f32>() + 4.0 * gap + 12.0);
                    ui.painter().set(background, egui::Shape::rect_filled(rect, 4.0, ui.visuals().faint_bg_color));
                }
            };
            let titles = [tr!("Name", "Name"), tr!("Typ", "Type"), tr!("Adresse", "Address"), tr!("Stand", "State"), ""];
            row(ui, false, &mut |column, ui| {
                ui.label(theme::bold(titles[column]));
            });
            for (index, book) in self.address_books.iter().enumerate() {
                let count = self.book_contacts.get(&book.id).map(Vec::len);
                let contacts = |n: usize| if n == 1 { tr!("1 Kontakt", "1 contact").to_string() } else { trf!("{n} Kontakte", "{n} contacts") };
                let loading = matches!(self.book_states.get(&book.id), Some(BookState::Loading));
                row(ui, index % 2 == 0, &mut |column, ui| match column {
                    0 => {
                        ui.add(egui::Label::new(&book.name).truncate());
                    }
                    1 => {
                        ui.label(if book.kind == AddressBook::CARDDAV { "CardDAV" } else { book.kind.as_str() });
                    }
                    2 => {
                        let address = if book.user.is_empty() { book.url.clone() } else { trf!("{}\nAnmeldung als {}", "{}\nSigns in as {}", book.url, book.user) };
                        ui.add(egui::Label::new(&book.url).truncate()).on_hover_text(address);
                    }
                    3 => match self.book_states.get(&book.id) {
                        Some(BookState::Loading) => {
                            ui.add(egui::Spinner::new().size(14.0));
                            ui.label(tr!("Lädt ...", "Loading ..."));
                        }
                        Some(BookState::Failed(error)) => {
                            ui.colored_label(ui.visuals().error_fg_color, tr!("Fehler", "Error")).on_hover_text(error);
                        }
                        Some(BookState::Loaded) | None => {
                            ui.label(count.map_or_else(|| tr!("Noch nicht geladen", "Not loaded yet").to_string(), contacts));
                        }
                    },
                    // From the right edge inwards.
                    _ => {
                        // Deleting takes a second click on the same button.
                        if self.book_delete.as_deref() == Some(book.id.as_str()) {
                            if ui.button(tr!("Wirklich löschen?", "Really delete?")).clicked() {
                                delete = Some(book.id.clone());
                            }
                            return;
                        }
                        if ui.button(icon_text(ICON_DELETE)).on_hover_text(tr!("Löschen", "Delete")).clicked() {
                            self.book_delete = Some(book.id.clone());
                        }
                        if ui.button(icon_text(ICON_EDIT)).on_hover_text(tr!("Bearbeiten", "Edit")).clicked() {
                            edit = Some(BookForm::edit(book));
                        }
                        if ui.add_enabled(!loading, egui::Button::new(icon_text(ICON_REFRESH))).on_hover_text(tr!("Neu laden", "Load again")).clicked() {
                            reload = Some(book.clone());
                        }
                    }
                });
            }
            // Why a download failed, readable without pointing at it.
            for book in &self.address_books {
                if let Some(BookState::Failed(error)) = self.book_states.get(&book.id) {
                    ui.add_space(6.0);
                    // What was loaded the last time stays in use.
                    let kept = match self.book_contacts.get(&book.id).map(Vec::len) {
                        Some(n) => trf!(" Es gilt der Stand vom letzten Mal ({n} Kontakte).", " What was loaded the last time stays in use ({n} contacts)."),
                        None => String::new(),
                    };
                    ui.label(egui::RichText::new(format!("{}: {error}.{kept}", book.name)).color(ui.visuals().error_fg_color).small());
                }
            }
        });
        if let Some(book) = reload {
            let ctx = ui.ctx().clone();
            self.download_address_book(&ctx, &book);
        }
        if let Some(form) = edit {
            self.book_form = Some(form);
            self.book_delete = None;
        }
        if let Some(id) = delete {
            self.book_delete = None;
            self.delete_address_book(&id);
        }
    }

    /// The form for an external address book, shown in place of the table.
    fn book_form_page(&mut self, ui: &mut egui::Ui) {
        let Some(form) = &mut self.book_form else { return };
        let (mut save, mut cancel) = (false, false);
        ui.heading(if form.id.is_empty() { tr!("Adressbuch hinzufügen", "Add an address book") } else { tr!("Adressbuch bearbeiten", "Edit the address book") });
        ui.add_space(8.0);
        egui::Grid::new("book_form").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label(tr!("Typ", "Type"));
            ui.label("CardDAV");
            ui.end_row();
            ui.label(tr!("Name", "Name"));
            ui.add(egui::TextEdit::singleline(&mut form.name).hint_text(tr!("z. B. Kunden", "e.g. Customers")).desired_width(380.0));
            ui.end_row();
            ui.label(tr!("Adresse", "Address"));
            ui.add(egui::TextEdit::singleline(&mut form.url).hint_text("https://server/.well-known/carddav").desired_width(380.0));
            ui.end_row();
            ui.label(tr!("Benutzername", "User name"));
            ui.add(egui::TextEdit::singleline(&mut form.user).desired_width(380.0));
            ui.end_row();
            ui.label(tr!("Kennwort", "Password"));
            ui.add(egui::TextEdit::singleline(&mut form.password).password(true).desired_width(380.0));
            ui.end_row();
        });
        ui.add_space(4.0);
        ui.label(egui::RichText::new(tr!("Benutzername und Kennwort nur ausfüllen, wenn der Server eine Anmeldung verlangt. Sie werden verschlüsselt auf diesem Computer gespeichert.", "Fill in user name and password only if the server asks for a login. They are stored encrypted on this computer.")).weak().small());
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            save = ui.add_enabled(form.complete(), egui::Button::new(tr!("Speichern", "Save"))).on_disabled_hover_text(tr!("Die Domäne des Servers oder eine Adresse mit https:// eingeben", "Enter the domain of the server or an address with https://")).clicked();
            cancel = ui.button(tr!("Abbrechen", "Cancel")).clicked();
        });
        if save {
            let ctx = ui.ctx().clone();
            self.save_book_form(&ctx);
        } else if cancel {
            self.book_form = None;
        }
    }

    /// Opens the store again after a reset removed it. Does nothing if it is open.
    fn ensure_store(&mut self) {
        if self.store.is_none() && self.store_usable {
            self.store = Store::open(profile_argument().as_deref()).ok();
        }
    }

    /// Stores where the main window is once it has stayed there for a moment. Not only at the
    /// end, because the program does not get to that when Windows shuts down.
    fn update_window_place(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if self.demo {
            return;
        }
        let before = self.window_place.map(|(place, _)| place);
        let Some(place) = frame.winit_window().and_then(|window| place::of(window, before)) else { return };
        if before != Some(place) {
            self.window_place = Some((place, Instant::now()));
        }
        if self.window_stored == Some(place) || self.store.is_none() {
            return;
        }
        match self.window_place.and_then(|(_, since)| WINDOW_SETTLED.checked_sub(since.elapsed())) {
            Some(wait) => ctx.request_repaint_after(wait),
            None => self.store_window_place(),
        }
    }

    /// Writes the place of the main window to the store. After a reset there is none, and
    /// this does not make a new one.
    fn store_window_place(&mut self) {
        let (Some(store), Some((place, _))) = (&self.store, self.window_place) else { return };
        if self.window_stored != Some(place) {
            // Not worth a message if it fails, nor another attempt before the next move.
            let _ = store.save_window(&place);
            self.window_stored = Some(place);
        }
    }

    /// Deletes everything miphone has saved and returns the window to its first-start state.
    fn reset_everything(&mut self, ctx: &egui::Context) {
        self.ensure_store();
        let result = match self.store.take() {
            Some(store) => store.reset(),
            None => Ok(()),
        };
        self.login = LoginForm::default();
        match result {
            Ok(()) => self.login.notice = Some(tr!("Alle gespeicherten Daten wurden gelöscht.", "All saved data has been deleted.").into()),
            Err(e) => self.login.error = Some(trf!("Zurücksetzen fehlgeschlagen: {e:#}", "The reset failed: {e:#}")),
        }
        self.window_stored = None;
        self.saved_password = None;
        self.pending_password = None;
        self.history.clear();
        self.missed_calls = 0;
        self.last_name_first = false;
        self.widget_below_pad = Widget::default();
        self.contact_form = None;
        self.save_offer = None;
        self.contact_tab = ContactTab::Company;
        self.set_own_contacts(Vec::new());
        self.set_contacts(Vec::new());
        self.address_books.clear();
        self.book_contacts.clear();
        self.book_states.clear();
        (self.books_window, self.book_form, self.book_delete) = (false, None, None);
        self.set_phone_book(Vec::new());
        self.directory_timestamp = serde_json::Value::Null;
        (self.cx_login, self.cx_form) = Default::default();
        self.agent.stop();
        *self.audio.lock().unwrap() = Default::default();
        self.automatic_codecs_again();
        self.popup_corner = Some(Corner::default());
        self.popup_preview = None;
        self.headset_enabled = false;
        self.busylight_enabled = false;
        self.status_signs = false;
        self.update_check = true;
        self.skipped_update = None;
        self.ring_outputs.clear();
        self.ring_tone = Tone::default();
        self.ring_volume = DEFAULT_RING_VOLUME;
        self.ring_preview = false;
        self.theme = egui::ThemePreference::System;
        ctx.set_theme(self.theme);
    }

    /// The codecs in use by name, in the order of the offer.
    fn enabled_codecs(&self) -> Vec<String> {
        self.codecs.iter().filter(|(_, on)| *on).map(|(c, _)| c.name().to_string()).collect()
    }

    /// The codecs without a choice of the user: those of the profile, else the default.
    fn automatic_codecs(&self) -> Vec<(AudioCodec, bool)> {
        codec_rows(&self.profile_codecs.clone().unwrap_or_else(AudioCodec::default_names))
    }

    /// Takes over the codecs the user chose.
    fn choose_codecs(&mut self, rows: Vec<(AudioCodec, bool)>) {
        self.codecs = rows;
        self.codecs_chosen = true;
        self.apply_codecs();
    }

    /// Leaves the codecs to the profile or the default again.
    fn automatic_codecs_again(&mut self) {
        self.codecs = self.automatic_codecs();
        self.codecs_chosen = false;
        self.apply_codecs();
    }

    /// Hands the codecs to the session and the running user agent.
    fn apply_codecs(&mut self) {
        let names = self.enabled_codecs();
        *self.shared_codecs.lock().unwrap() = self.codecs_chosen.then(|| names.clone());
        self.send(Command::SetCodecs(names));
    }

    /// The profile of the account in use is known: without a choice of the user its codecs apply.
    fn take_profile_codecs(&mut self, codecs: Option<Vec<String>>) {
        self.profile_codecs = codecs;
        if !self.codecs_chosen {
            self.automatic_codecs_again();
        }
    }

    /// Writes the current settings to the encrypted store.
    fn persist(&mut self) {
        self.ensure_store();
        let Some(store) = &self.store else { return };
        let devices = self.audio.lock().unwrap().clone();
        let settings = Settings {
            server: self.login.server.trim().to_string(),
            user: self.login.user.trim().to_string(),
            password: self.saved_password.clone(),
            stay_logged_in: self.login.stay_logged_in,
            deployment: self.login.deployment.clone().filter(|_| self.login.stay_logged_in),
            number: self.login.number.clone(),
            teleworker: self.login.teleworker,
            theme: theme_name(self.theme).to_string(),
            audio_input: devices.input,
            audio_output: devices.output,
            last_name_first: self.last_name_first,
            ring_outputs: self.ring_outputs.clone(),
            ringtone: self.ring_tone.to_setting(),
            ring_volume: Some(self.ring_volume),
            noise_suppression: Some(devices.noise_suppression),
            compressor: Some(devices.compressor),
            call_popup: Some(popup::to_setting(self.popup_corner).to_string()),
            headset: Some(self.headset_enabled),
            busylight: Some(self.busylight_enabled),
            status_signs: self.status_signs,
            update_check: Some(self.update_check),
            skipped_update: self.skipped_update.clone(),
            address_books: self.address_books.clone(),
            // Only a choice of the user is stored; otherwise the profile or the default decides.
            codecs: self.codecs_chosen.then(|| self.enabled_codecs()),
            cx: self.cx_login.clone(),
            widget_below_pad: self.widget_below_pad.to_setting().to_string(),
        };
        if let Err(e) = store.save_settings(&settings) {
            self.status_line = trf!("Speichern fehlgeschlagen: {e:#}", "Saving failed: {e:#}");
        }
    }

    fn enter_demo(&mut self, variant: &str) {
        self.demo = true;
        self.logged_in = true;
        self.number = Some("1234".into());
        self.user_name = "Max Mustermann".into();
        self.status_line = tr!("Demo-Modus ohne Verbindung", "Demo mode without a connection").into();
        self.state.registered = true;
        let now = chrono::Local::now();
        let entry = |peer: &str, incoming, answered, minutes, secs| HistoryEntry {
            peer: peer.into(),
            incoming,
            answered,
            forwarded: false,
            started: now - chrono::Duration::minutes(minutes),
            duration: answered.then(|| Duration::from_secs(secs)),
        };
        let status = |id: i64, name: &str, im: &str, calls| Status { id: id.into(), name: name.into(), im_status: im.into(), available_for_calls: calls, from_teams: false, message: None };
        self.statuses = vec![status(1, "Im Büro", "Idle", true), status(2, "Mobil", "Away", true), status(3, "Nicht stören", "Away", false)];
        self.current_status = self.statuses.first().cloned();
        self.own_message.on_server(Some(if variant == "message" { String::new() } else { "Bis 12 Uhr im Termin".into() }));
        let person = |id: &str, first: &str, last: &str, dept: &str, numbers: &[&str]| Contact {
            id: id.into(),
            first_name: first.into(),
            last_name: last.into(),
            department: dept.into(),
            phones: numbers.iter().map(|n| micollab::Phone { number: (*n).into(), label: "Work".into() }).collect(),
            presence_id: Some(format!("{id}@demo")),
            ..Contact::default()
        };
        self.set_contacts(vec![
            person("c1", "Erika", "Muster", "Vertrieb", &["1001", "0170 1234567", "+49 30 1234567"]),
            person("c2", "Max", "Beispiel", "Technik", &["1002"]),
            person("c3", "Anna", "Schmidt", "Buchhaltung", &["1003"]),
            person("c4", "Jonas", "Weber", "Technik", &["1004"]),
        ]);
        // Two of them have a picture.
        for (contact, background, clothes) in [("c1", [120, 170, 200], [40, 60, 90]), ("c4", [200, 180, 140], [70, 110, 90])] {
            self.pictures.insert_sample(contact, "demo", pictures::sample(background, clothes));
            self.contacts.iter_mut().filter(|c| c.id == contact).for_each(|c| c.picture = Some("demo".into()));
        }
        self.rebuild_names();
        self.groups = vec![ContactGroup { name: "Favoriten".into(), members: vec!["c1".into(), "c4".into()] }];
        self.set_own_contacts(vec![
            Contact { company: "Beispiel Handwerk".into(), presence_id: None, ..person("own-1", "Petra", "Klein", "", &["030 5550100"]) },
            Contact { presence_id: None, ..person("own-2", "Tom", "Berger", "", &[]) },
        ]);
        let seen = |telephony: &str, external: &str, name: &str| Presence {
            telephony_state: telephony.into(),
            external_presence: external.into(),
            status_name: name.into(),
            available_for_calls: true,
            ..Presence::default()
        };
        let saying = |text: &str, presence| Presence { message: Some(text.into()), ..presence };
        self.contact_presence = HashMap::from([
            ("c1@demo".to_string(), saying("Heute Nachmittag auf der Messe, dringende Fragen bitte an Max Beispiel", seen("Idle", "Default", "Im Büro"))),
            ("c2@demo".to_string(), saying("", seen("In A Call", "Default", "Im Büro"))),
            ("c3@demo".to_string(), seen("Idle", "Away", "Abwesend")),
        ]);
        self.history = vec![entry("Erika Muster (1001)", true, true, 95, 312), entry("0170 1234567", false, true, 40, 75), entry("1002", true, false, 12, 0)];
        let call = |phase| CallSnapshot { id: 1, peer: "Erika Muster (1001)".into(), queue: None, incoming: true, phase, muted: false, codec: Some("opus".into()), levels: None };
        match variant {
            "dial" => self.dial = "03012".into(),
            "cat" => self.widget_below_pad = Widget::Cat,
            "dog" => self.widget_below_pad = Widget::Dog,
            "bark" => {
                self.widget_below_pad = Widget::Dog;
                self.state.call = Some(CallSnapshot { codec: None, ..call(CallPhase::Incoming) });
            }
            "recent" => {
                // Enough calls to fill the widget below the dial pad.
                let earlier = (1..=12).rev().map(|n| entry(["1003", "030 5550100", "1004"][n % 3], n % 2 == 0, n % 4 != 0, n as i64 * 400, 60));
                self.history.splice(0..0, earlier);
                self.widget_below_pad = Widget::History;
            }
            "call" => {
                self.state.call = Some(CallSnapshot { levels: Some(levels::sample()), ..call(CallPhase::Active) });
                self.tracked = vec![Tracked { id: 1, peer: "Erika Muster (1001)".into(), incoming: true, started: now, connected: Some(Instant::now()), forwarded: false }];
            }
            "consult" => {
                self.enter_demo("call");
                (self.number, self.acd) = (Some("1000".into()), true);
                for (name, cause, session, primary, features, number, person) in [
                    ("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001", "Erika Muster"),
                    ("CallOriginatedEvent", "ConsCallInvoked", "A2", "A1", 2560000, "1001", "Erika Muster"),
                    ("CallEstablishedEvent", "Answered", "A2", "A1", 471680, "1002", "Max Beispiel"),
                ] {
                    let event = serde_json::json!({ "EVENT__NAME": name, "EVENT_CAUSE_TEXT": cause, "SESSION_ID": session, "PRIMARY_CALL_ID": primary, "THIS_DEVICE_NUM": "1000",
                        "ALLOWED_FEATURES": features, "DI2_OTHER_DEVICE_DN": number, "DI2_OTHER_DEVICE_NAME": person });
                    if let Some(event) = cti::CallEvent::parse(&event) {
                        self.on_call_event(&event);
                    }
                }
            }
            "dialing" => {
                self.state.call = Some(CallSnapshot { incoming: false, codec: None, ..call(CallPhase::Dialing) });
                self.tracked = vec![Tracked { id: 1, peer: "Erika Muster (1001)".into(), incoming: false, started: now, connected: None, forwarded: false }];
            }
            "incoming" => self.state.call = Some(CallSnapshot { codec: None, ..call(CallPhase::Incoming) }),
            "queue" => self.state.call = Some(CallSnapshot { queue: Some("Kundendienst".into()), codec: None, ..call(CallPhase::Incoming) }),
            "history" => self.page = Page::History,
            "contacts" => self.page = Page::Contacts,
            "available" => (self.page, self.only_available) = (Page::Contacts, true),
            "numbers" => {
                self.page = Page::Contacts;
                self.demo_number_menu = true;
            }
            "own" => {
                self.page = Page::Contacts;
                self.contact_tab = ContactTab::Own;
            }
            "newcontact" => {
                self.page = Page::Contacts;
                self.contact_form = Some(ContactForm::default());
            }
            "savenumber" => self.save_offer = Some("0170 7654321".into()),
            "missed" => self.missed_calls = 2,
            "closing" => self.closing = Some(Instant::now()),
            "settings" => {
                self.page = Page::Settings;
                self.can_switch_account = true;
            }
            "ringing" => self.show_section(Section::Ringing),
            "audio" => self.show_section(Section::Audio),
            "connection" => {
                self.show_section(Section::Connection);
                self.can_switch_account = true;
            }
            "general" => self.show_section(Section::General),
            "books" | "newbook" => {
                self.show_section(Section::Contacts);
                self.books_window = true;
                let book = |id: &str, name: &str, url: &str, user: &str| AddressBook { id: id.into(), kind: AddressBook::CARDDAV.into(), name: name.into(), url: url.into(), user: user.into(), password: String::new() };
                self.address_books = vec![
                    book("b1", "Kunden", "https://dav.example.org/.well-known/carddav", ""),
                    book("b2", "Lieferanten", "https://cloud.example.com/remote.php/dav/addressbooks/users/max/lieferanten/", "max"),
                    book("b3", "Verband", "https://adressen.example.net/dav/", "max"),
                ];
                let people = |n: usize| (0..n).map(|i| Contact { id: format!("carddav:{n}-{i}"), ..Contact::default() }).collect::<Vec<_>>();
                self.book_contacts = HashMap::from([("b1".to_string(), people(1256)), ("b3".to_string(), people(87))]);
                self.book_states = HashMap::from([("b1".to_string(), BookState::Loaded), ("b2".to_string(), BookState::Loading), ("b3".to_string(), BookState::Failed("CardDAV: adressen.example.net lehnt Benutzername oder Kennwort ab".into()))]);
                self.merge_address_books();
                if variant == "newbook" {
                    self.book_form = Some(BookForm::default());
                }
            }
            "status" => self.demo_status_menu = true,
            "agent" => self.agent = agent::Agent::sample(true),
            "team" => {
                self.agent = agent::Agent::sample(false);
                self.page = Page::Team;
            }
            "cx" => {
                self.show_section(Section::ContactCenter);
                self.agent = agent::Agent::sample(false);
                self.cx_login = CxLogin { server: "cx.example.org".into(), user: "max.mustermann@example.org".into(), password: "geheim".into() };
                self.cx_form = agent::Form::of(&self.cx_login);
            }
            "message" => self.own_message.edit(),
            "offline" => {
                self.demo_status_menu = true;
                self.state.registered = false;
                self.offline = Some(End::Evicted);
                self.status_from_teams = Some(true);
                self.status_line = offline_text(End::Evicted).into();
            }
            "teams" => {
                self.demo_status_menu = true;
                self.status_from_teams = Some(true);
                self.statuses = vec![Status { from_teams: true, ..status(1, "Available", "Idle", true) }];
                self.current_status = self.statuses.first().cloned();
            }
            "managestatus" | "editstatus" => {
                self.show_section(Section::Reach);
                self.status_from_teams = Some(true);
                (self.status_window, self.status_page) = (true, statuses::Page::sample());
                if variant == "editstatus" {
                    self.status_page.open(0);
                }
            }
            "mynumbers" | "editnumber" => {
                self.show_section(Section::Reach);
                (self.numbers_window, self.numbers_page) = (true, numbers::Page::sample());
                if variant == "editnumber" {
                    self.numbers_page.open(Some(5));
                }
            }
            "update" => {
                self.update = UpdateState::Available(Release::sample("9.9.9"));
                self.update_window = true;
            }
            // The login form as on first start, without reading or writing saved data.
            "login" => self.logged_in = false,
            "link" => {
                self.logged_in = false;
                self.login.link = Some(LinkForm::default());
            }
            "reset" => {
                self.logged_in = false;
                self.login.confirm_reset = true;
            }
            _ => {}
        }
    }

    /// Signs in at the contact center, if there is a login for it, to show the agent status.
    fn start_agent(&mut self, ctx: &egui::Context) {
        if self.demo || !self.logged_in {
            return;
        }
        if self.cx_login.complete() {
            self.agent.start(&self.runtime, ctx, &self.cx_login);
        } else {
            self.agent.stop();
        }
    }

    fn send(&self, cmd: Command) {
        if let Some(tx) = &self.commands {
            let _ = tx.try_send(cmd);
        }
    }

    fn start_login(&mut self, ctx: &egui::Context) {
        let (tx, rx) = std_mpsc::channel();
        let (cmd_tx, cmd_rx) = mpsc::channel(16);
        let (choice_tx, choice_rx) = mpsc::channel(4);
        let (status_tx, status_rx) = mpsc::channel(2);
        let (number_tx, number_rx) = mpsc::channel(2);
        let (call_tx, call_rx) = mpsc::channel(2);
        let (watch_tx, watch_rx) = mpsc::unbounded_channel();
        let (refresh_tx, refresh_rx) = mpsc::channel(2);
        // Start from the cached directory if it belongs to this account.
        let cache = self.store.as_ref().map(Store::load_directory).filter(|c| c.owner == self.directory_owner()).unwrap_or_default();
        // Without the links to the pictures the directory is loaded anew; until then it will do.
        self.directory_timestamp = if cache.with_pictures { cache.timestamp } else { serde_json::Value::Null };
        let stored = self.store.as_ref().map(Store::load_pictures).filter(|c| c.owner == self.directory_owner()).unwrap_or_default();
        let (pictures, picture_rx) = pictures::Pictures::start(stored.pictures);
        self.pictures = pictures;
        self.set_contacts(cache.contacts);
        self.directory_loading = true;
        self.watchlist.lock().unwrap().clear();
        let links = ServerLinks {
            choices: choice_rx,
            status_settings: status_rx,
            own_numbers: number_rx,
            call_requests: call_rx,
            watchlist: self.watchlist.clone(),
            watch_changed: watch_rx,
            directory_since: self.directory_timestamp.clone(),
            have_directory: !self.contacts.is_empty(),
            refresh_directory: refresh_rx,
            pictures: picture_rx,
        };
        let notify = Notifier { tx, ctx: ctx.clone() };
        let password = std::mem::take(&mut self.login.password);
        // Kept until the login is through: needed again if an extension has to be chosen first.
        self.pending_password = Some(password.clone());
        self.login.number_choices.clear();
        self.runtime.spawn(session(
            self.login.server.trim().to_string(),
            self.login.user.trim().to_string(),
            self.login.number.clone(),
            self.login.teleworker,
            password,
            self.login.deployment.clone(),
            self.audio.clone(),
            self.shared_codecs.clone(),
            notify,
            cmd_rx,
            links,
            self.switch_account.clone(),
        ));
        self.watch_signal = Some(watch_tx);
        self.refresh_directory = Some(refresh_tx);
        self.backend = Some(rx);
        self.commands = Some(cmd_tx);
        self.status_choice = Some(choice_tx);
        self.status_requests = Some(status_tx);
        self.number_requests = Some(number_tx);
        self.call_requests = Some(call_tx);
        self.login.busy = true;
        self.login.error = None;
        self.login.notice = None;
        self.login.confirm_reset = false;
    }

    /// Redeems a deployment link. The login follows once it told the account.
    fn open_link(&mut self, ctx: &egui::Context, link: provision::DeployLink) {
        let (tx, rx) = std_mpsc::channel();
        let notify = Notifier { tx, ctx: ctx.clone() };
        self.runtime.spawn(async move {
            notify.send(match provision::open_link(&link, false, VERBOSE).await {
                Ok(account) => Backend::LinkOpened(account),
                Err(e) => Backend::LoginFailed(format!("{e:#}")),
            });
        });
        self.backend = Some(rx);
        self.login.number_choices.clear();
        self.login.busy = true;
        (self.login.error, self.login.notice, self.login.confirm_reset) = (None, None, false);
    }

    fn logout(&mut self) {
        self.switch_account.store(false, Ordering::SeqCst);
        self.send(Command::Quit);
        self.save_pictures();
        (self.pictures, self.caller_photo) = (Default::default(), None);
        // Logging out also forgets the stored password, the access to the profile a link gave,
        // the chosen extension and the choice of SIP account, so the next login starts from the profile; server and user name stay.
        self.saved_password = None;
        self.pending_password = None;
        self.login.deployment = None;
        self.login.number = None;
        self.login.teleworker = None;
        self.can_switch_account = false;
        self.login.number_choices.clear();
        self.persist();
        // The session signs off in the background; the window returns to the login form.
        self.backend = None;
        self.commands = None;
        self.status_choice = None;
        self.status_requests = None;
        self.number_requests = None;
        (self.call_requests, self.call_asked) = (None, None);
        self.lines.clear();
        self.offline = None;
        (self.status_window, self.status_page) = (false, Default::default());
        (self.numbers_window, self.numbers_page) = (false, Default::default());
        self.agent.stop();
        self.statuses.clear();
        self.current_status = None;
        self.status_from_teams = None;
        self.presence = None;
        self.own_message = Default::default();
        self.user_name.clear();
        self.watch_signal = None;
        self.refresh_directory = None;
        self.contact_presence.clear();
        self.groups.clear();
        self.contact_group = None;
        self.contact_search.clear();
        (self.only_available, self.available_scan) = (false, Default::default());
        self.contact_form = None;
        self.save_offer = None;
        self.contact_tab = ContactTab::Company;
        // The user's own contacts belong to this computer, not to the account, and stay.
        self.set_contacts(Vec::new());
        self.logged_in = false;
        self.login.busy = false;
        self.number = None;
        self.state = Snapshot::default();
        self.tracked.clear();
        self.missed_calls = 0;
        self.status_line.clear();
        self.page = Page::Phone;
    }

    /// Identifies the account a cached directory belongs to.
    fn directory_owner(&self) -> String {
        format!("{}|{}", self.login.server.trim().to_lowercase(), self.login.user.trim().to_lowercase())
    }

    /// Replaces the directory, keeping it sorted and the number lookup up to date.
    fn set_contacts(&mut self, mut contacts: Vec<Contact>) {
        sort_contacts(&mut contacts, self.last_name_first);
        self.contacts = contacts;
        self.rebuild_names();
    }

    /// Replaces the user's own contacts, keeping them sorted and the number lookup up to date.
    fn set_own_contacts(&mut self, mut contacts: Vec<Contact>) {
        sort_contacts(&mut contacts, self.last_name_first);
        self.own_contacts = contacts;
        self.rebuild_names();
    }

    /// Replaces the phone book, keeping it sorted and the number lookup up to date.
    fn set_phone_book(&mut self, mut contacts: Vec<Contact>) {
        sort_contacts(&mut contacts, self.last_name_first);
        self.phone_book = contacts;
        self.rebuild_names();
    }

    /// Rebuilds the lookup of names by number. A number in several lists is named by the
    /// user's own contact, then by the directory, then by the phone book.
    fn rebuild_names(&mut self) {
        self.suggestions = None;
        self.names_by_number = self
            .phone_book
            .iter()
            .chain(&self.contacts)
            .chain(&self.own_contacts)
            .filter(|c| !c.name().is_empty())
            .flat_map(|c| c.phones.iter().map(|p| (number_key(&p.number), c.name())))
            .filter(|(key, _)| !key.is_empty())
            .collect();
        // Of several contacts with the same number the one whose name is shown counts, even if
        // it has no picture: the name must not go with the picture of somebody else.
        self.pictures_by_number.clear();
        for contact in self.contacts.iter().filter(|c| !c.name().is_empty()) {
            for key in contact.phones.iter().map(|p| number_key(&p.number)).filter(|key| !key.is_empty()) {
                match &contact.picture {
                    Some(link) => self.pictures_by_number.insert(key, (contact.id.clone(), link.clone())),
                    None => self.pictures_by_number.remove(&key),
                };
            }
        }
    }

    /// Stores the pictures that came since the last time.
    fn save_pictures(&mut self) {
        if let Some(pictures) = self.pictures.to_save(&self.contacts) {
            let cache = PictureCache { owner: self.directory_owner(), pictures };
            if let Some(Err(e)) = self.store.as_ref().map(|s| s.save_pictures(&cache)) {
                self.status_line = format!("{e:#}");
            }
        }
    }

    /// Stores the contact of the form and closes it; on failure the form stays open.
    fn save_contact_form(&mut self) {
        let Some(form) = &self.contact_form else { return };
        let mut contact = form.contact();
        self.ensure_store();
        match &self.store {
            Some(store) => {
                if let Err(e) = store.save_own_contact(&mut contact) {
                    self.status_line = trf!("Kontakt konnte nicht gespeichert werden: {e:#}", "The contact could not be saved: {e:#}");
                    return;
                }
            }
            // Without a store the contact lives until the program ends.
            None if contact.id.is_empty() => contact.id = format!("unsaved-{}", chrono::Local::now().timestamp_micros()),
            None => {}
        }
        let mut contacts = std::mem::take(&mut self.own_contacts);
        contacts.retain(|c| c.id != contact.id);
        contacts.push(contact);
        self.set_own_contacts(contacts);
        self.contact_form = None;
        self.contact_tab = ContactTab::Own;
    }

    /// Deletes the contact of the form and closes it; on failure the form stays open.
    fn delete_contact_form(&mut self) {
        let Some(id) = self.contact_form.as_ref().map(|form| form.id.clone()) else { return };
        self.ensure_store();
        if let Some(Err(e)) = self.store.as_ref().map(|s| s.delete_own_contact(&id)) {
            self.status_line = trf!("Kontakt konnte nicht gelöscht werden: {e:#}", "The contact could not be deleted: {e:#}");
            return;
        }
        let mut contacts = std::mem::take(&mut self.own_contacts);
        contacts.retain(|c| c.id != id);
        self.set_own_contacts(contacts);
        self.contact_form = None;
    }

    /// Applies the result of a directory sync and stores it encrypted.
    fn merge_directory(&mut self, changed: Vec<Contact>, deleted: Vec<String>, timestamp: serde_json::Value, full: bool) {
        let mut contacts = if full { Vec::new() } else { std::mem::take(&mut self.contacts) };
        contacts.retain(|c| !deleted.contains(&c.id) && !changed.iter().any(|n| n.id == c.id));
        contacts.extend(changed);
        self.set_contacts(contacts);
        self.directory_timestamp = timestamp;
        self.directory_loading = false;
        self.ensure_store();
        let cache = DirectoryCache { owner: self.directory_owner(), timestamp: self.directory_timestamp.clone(), contacts: self.contacts.clone(), with_pictures: true };
        if let Some(Err(e)) = self.store.as_ref().map(|s| s.save_directory(&cache)) {
            self.status_line = trf!("Verzeichnis konnte nicht gespeichert werden: {e:#}", "The directory could not be saved: {e:#}");
        }
    }

    /// A caller or callee as shown to the user: with the name from the directory if the
    /// server gave only a number.
    fn named(&self, peer: &str) -> String {
        if peer.contains('(') {
            return peer.to_string(); // already "Name (number)"
        }
        match self.names_by_number.get(&number_key(peer)) {
            Some(name) => format!("{name} ({peer})"),
            None => peer.to_string(),
        }
    }

    /// Closing the window signs off like "Abmelden", which takes a moment. The window stays
    /// open with a notice until that is done, so it does not look as if nothing happened.
    fn handle_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && self.closing.is_none() && self.logged_in && self.commands.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.closing = Some(Instant::now());
            self.send(Command::Quit);
        }
        // A second request to close, by us below or by an impatient user, goes through.
        let Some(since) = self.closing else { return };
        if self.demo {
            return; // the demo only shows the notice
        }
        // After the telephone system, the MiCollab server is told as well; leave it a moment.
        let done = self.signed_off.is_some_and(|at| at.elapsed() >= CLOSE_GRACE) || since.elapsed() >= CLOSE_TIMEOUT;
        if done {
            self.commands = None;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    /// The notice in the middle of the window while it is closing.
    fn closing_notice(&self, ctx: &egui::Context) {
        if self.closing.is_none() {
            return;
        }
        egui::Modal::new(egui::Id::unique("closing")).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                ui.add(egui::Spinner::new().size(22.0));
                ui.add_space(6.0);
                let text = if self.restart.is_some() { tr!("Wird neu gestartet ...", "Restarting ...") } else { tr!("Wird beendet ...", "Closing ...") };
                ui.label(egui::RichText::new(text).size(16.0));
                ui.add_space(6.0);
            });
        });
    }

    /// Asks GitHub for a newer version, if this build knows where its releases are.
    fn look_for_update(&mut self, ctx: &egui::Context, asked: bool) {
        let Some(repository) = update::REPOSITORY else { return };
        if !update::can_install() {
            return;
        }
        if matches!(self.update, UpdateState::Checking | UpdateState::Installing(_) | UpdateState::Restarting) {
            return;
        }
        self.last_update_check = Some(Instant::now());
        if asked {
            self.update = UpdateState::Checking;
        }
        let (tx, ctx) = (self.update_results.0.clone(), ctx.clone());
        self.runtime.spawn(async move {
            let result = update::check(repository, update::CURRENT).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(UpdateMessage::Checked { result, asked });
            ctx.request_repaint();
        });
    }

    /// Downloads the update and puts it in the place of the program.
    fn install_update(&mut self, ctx: &egui::Context, release: Release) {
        self.update = UpdateState::Installing(release.clone());
        let (tx, ctx) = (self.update_results.0.clone(), ctx.clone());
        self.runtime.spawn(async move {
            let result = update::install(&release).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(UpdateMessage::Installed(result));
            ctx.request_repaint();
        });
    }

    /// Looks for updates from time to time, takes in what came of it and starts the
    /// updated program when no call is in the way.
    fn update_updates(&mut self, ctx: &egui::Context) {
        if self.update_check && !self.demo && self.last_update_check.is_none_or(|at| at.elapsed() >= UPDATE_INTERVAL) {
            self.look_for_update(ctx, false);
        }
        let messages: Vec<UpdateMessage> = self.update_results.1.try_iter().collect();
        for message in messages {
            match message {
                UpdateMessage::Checked { result: Ok(Some(release)), asked } => {
                    let known = matches!(&self.update, UpdateState::Available(old) if old.version == release.version);
                    // Asked once per version found, and not at all for one the user skipped.
                    if asked || (!known && self.skipped_update.as_deref() != Some(release.version.as_str())) {
                        self.update_window = true;
                    }
                    self.update = UpdateState::Available(release);
                }
                UpdateMessage::Checked { result: Ok(None), .. } => self.update = UpdateState::Current,
                UpdateMessage::Checked { result: Err(error), asked } => {
                    // A search nobody asked for fails quietly; the next one may work.
                    if asked {
                        self.update = UpdateState::Failed { error: trf!("Die Suche nach Updates ist fehlgeschlagen: {error}", "Looking for updates failed: {error}"), page: None };
                    }
                }
                UpdateMessage::Installed(Ok(program)) => {
                    self.restart = Some(program);
                    self.update = UpdateState::Restarting;
                }
                UpdateMessage::Installed(Err(error)) => {
                    let page = match &self.update {
                        UpdateState::Installing(release) => Some(release.page.clone()),
                        _ => None,
                    };
                    self.update = UpdateState::Failed { error: trf!("Das Update konnte nicht installiert werden: {error}", "The update could not be installed: {error}"), page };
                    self.update_window = true;
                }
            }
        }
        // Closing signs the softphone off first, see `handle_close`; `on_exit` starts the new one.
        if self.restart.is_some() && self.closing.is_none() && self.state.call.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// The window that offers an update and shows how its installation goes. It stays away
    /// during a call.
    fn update_window(&mut self, ctx: &egui::Context) {
        if !self.update_window || self.closing.is_some() || self.state.call.is_some() {
            return;
        }
        let mut install = None;
        egui::Modal::new(egui::Id::unique("update")).show(ctx, |ui| {
            ui.set_width(280.0);
            match &self.update {
                UpdateState::Available(release) => {
                    ui.heading(tr!("Update verfügbar", "Update available"));
                    ui.add_space(6.0);
                    ui.label(trf!("miphone {} ist verfügbar. Installiert ist {}.", "miphone {} is available. Installed is {}.", release.version, update::CURRENT));
                    ui.hyperlink_to(tr!("Was ist neu?", "What's new?"), &release.page);
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(tr!("Zum Aktualisieren meldet sich miphone ab und startet neu.", "To update, miphone signs out and starts again.")).weak().small());
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button(tr!("Jetzt aktualisieren", "Update now")).clicked() {
                            install = Some(release.clone());
                        }
                        if ui.button(tr!("Später", "Later")).clicked() {
                            self.update_window = false;
                        }
                        if ui.button(tr!("Überspringen", "Skip")).on_hover_text(tr!("Nach dieser Version nicht mehr fragen", "Do not ask about this version again")).clicked() {
                            self.skipped_update = Some(release.version.clone());
                            self.update_window = false;
                        }
                    });
                }
                UpdateState::Installing(release) => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(22.0));
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(trf!("miphone {} wird geladen ...", "Downloading miphone {} ...", release.version)).size(16.0));
                    });
                }
                UpdateState::Failed { error, page } => {
                    ui.heading(tr!("Update fehlgeschlagen", "Update failed"));
                    ui.add_space(6.0);
                    ui.label(error);
                    if let Some(page) = page {
                        ui.hyperlink_to(tr!("Zur Seite der Version", "Go to the page of the version"), page);
                    }
                    ui.add_space(10.0);
                    if ui.button(tr!("Schließen", "Close")).clicked() {
                        self.update_window = false;
                    }
                }
                UpdateState::Unknown | UpdateState::Checking | UpdateState::Current | UpdateState::Restarting => self.update_window = false,
            }
        });
        if !self.update_window && self.skipped_update.is_some() {
            self.persist();
        }
        if let Some(release) = install {
            self.install_update(ctx, release);
        }
    }

    /// Keeps the headsets informed about the call and acts on their buttons.
    fn update_headset(&mut self, ctx: &egui::Context) {
        let wanted = headset::SUPPORTED && self.headset_enabled && self.logged_in && !self.demo;
        if !wanted {
            self.headset = None;
            return;
        }
        if self.headset.is_none() {
            let (pressed, buttons) = std_mpsc::channel();
            let ctx = ctx.clone();
            let headset = Headset::start(move |button| {
                let _ = pressed.send(button);
                ctx.request_repaint();
            });
            self.headset = Some((headset, buttons));
        }
        let Some((headset, buttons)) = &self.headset else { return };
        let call = self.state.call.as_ref().map(|call| (call.phase, call.muted));
        headset.set_lights(match call {
            Some((CallPhase::Incoming, _)) => CallLights { ringing: self.closing.is_none(), off_hook: false, muted: false },
            Some((_, muted)) => CallLights { ringing: false, off_hook: true, muted },
            None => CallLights::default(),
        });
        let pressed: Vec<Button> = buttons.try_iter().collect();
        for button in pressed {
            match (button, call) {
                (Button::Answer, Some((CallPhase::Incoming, _))) => self.send(Command::Answer),
                (Button::HangUp, Some((CallPhase::Dialing | CallPhase::Active | CallPhase::Held, _))) => self.hang_up(),
                (Button::ToggleMute, Some((CallPhase::Dialing | CallPhase::Active | CallPhase::Held, muted))) => self.send(Command::Mute(!muted)),
                _ => {}
            }
        }
    }

    /// Keeps the program driving the presence light informed about the call.
    fn update_busylight(&mut self) {
        if !(self.busylight_enabled && self.logged_in && !self.demo) {
            self.busylight = None;
            return;
        }
        let light = match self.state.call.as_ref().map(|call| call.phase) {
            // A call still ringing while the window closes is about to be declined.
            Some(CallPhase::Incoming) if self.closing.is_none() => Light::Ringing,
            Some(CallPhase::Incoming) | None => Light::Idle,
            Some(CallPhase::Dialing | CallPhase::Active | CallPhase::Held) => Light::InCall,
        };
        self.busylight.get_or_insert_with(Busylight::start).set(light);
    }

    /// Starts and stops the ringtone: it plays while a call rings here and while the user
    /// listens to it in the settings.
    fn update_ringer(&mut self) {
        let incoming = self.rings() && !self.demo && self.closing.is_none();
        if !self.shows_settings(Section::Ringing) {
            self.ring_preview = false;
        }
        match (incoming || self.ring_preview, self.ringer.is_some()) {
            (true, false) => self.ringer = Some(Ringer::start(self.ring_tone.clone(), self.ring_outputs.clone(), self.ring_volume as f32 / 100.0)),
            (false, true) => self.ringer = None,
            _ => {}
        }
        if let Some(error) = self.ringer.as_ref().and_then(Ringer::take_error) {
            self.status_line = error;
        }
    }

    /// What the popup shows: a call that rings here, one in progress, or a made-up one for the
    /// settings. A call in progress, whoever made it, is watched in the main window, so the
    /// popup shows it only while the user works with another program.
    fn popup_call(&self) -> Option<popup::Content> {
        self.popup_corner?;
        let Some(call) = &self.state.call else {
            return self.popup_preview.map(|_| popup::Content { peer: "Erika Muster (1001)".into(), queue: None, photo: None, talk: None });
        };
        if !(call.phase == CallPhase::Incoming || self.elsewhere) || self.popup_closed || self.closing.is_some() {
            return None;
        }
        let talk = match call.phase {
            CallPhase::Incoming => None,
            _ if let Some(line) = self.line_in_use() => Some(popup::Talk { since: line.connected, held: line.held, muted: call.muted }),
            CallPhase::Dialing => Some(popup::Talk { since: None, held: false, muted: call.muted }),
            CallPhase::Active | CallPhase::Held => Some(popup::Talk { since: Some(self.shown()?.connected?), held: call.phase == CallPhase::Held, muted: call.muted }),
        };
        Some(popup::Content { peer: self.named(&self.partner()?), queue: call.queue.clone(), photo: self.caller_photo.clone(), talk })
    }

    /// Finds out whether the user works with another program. A click on the popup changes
    /// nothing about that: it stays for those who are elsewhere, and who answers there with
    /// the main window in use goes on in that.
    fn update_elsewhere(&mut self, ctx: &egui::Context) {
        let (popups, windows): (Vec<_>, Vec<_>) = ctx.input(|i| i.raw.viewports.iter().map(|(id, window)| (*id, window.focused)).partition(|(id, _)| *id == popup::viewport()));
        let popup = popups.iter().any(|(_, focused)| *focused == Some(true));
        let main = windows.iter().any(|(id, focused)| *id == egui::ViewportId::ROOT && *focused != Some(false));
        let other = windows.iter().any(|(id, focused)| *id != egui::ViewportId::ROOT && *focused == Some(true));
        if main || other {
            (self.elsewhere_since, self.elsewhere) = (None, false);
        } else if !popup {
            let since = self.elsewhere_since.get_or_insert_with(Instant::now).elapsed();
            self.elsewhere = since >= LEAVE_GRACE;
        }
        // What is known of the windows beside the main one is as old as the last picture.
        if self.state.call.is_some() && !main && !self.elsewhere {
            ctx.request_repaint_after(LEAVE_GRACE);
        }
    }

    /// Acts on what was clicked in the popup and ends the sample of it after a while.
    fn update_popup(&mut self, ctx: &egui::Context) {
        use popup::Choice;
        self.update_elsewhere(ctx);
        let clicked = self.popup_clicked.lock().unwrap().take();
        if let Some(choice) = clicked {
            // The call may have changed just before the click, so the click has to fit it.
            match (choice, self.state.call.as_ref().map(|call| call.phase)) {
                (Choice::Answer, Some(CallPhase::Incoming)) => self.send(Command::Answer),
                (Choice::Decline, Some(CallPhase::Incoming)) => self.send(Command::Hangup),
                (Choice::HangUp, Some(CallPhase::Dialing | CallPhase::Active | CallPhase::Held)) => self.hang_up(),
                // With a call that came in the button is where the one to answer was: a double
                // click there is no wish to be muted.
                (Choice::Mute(muted), Some(CallPhase::Dialing | CallPhase::Active | CallPhase::Held)) => {
                    if self.shown().is_some_and(|t| !t.incoming || t.connected.is_some_and(|since| since.elapsed() >= MUTE_GRACE)) {
                        self.send(Command::Mute(muted));
                    }
                }
                (Choice::Close, Some(_)) => self.popup_closed = true,
                _ => {}
            }
            self.popup_preview = None;
        }
        if let Some(since) = self.popup_preview {
            match popup::PREVIEW.checked_sub(since.elapsed()) {
                Some(rest) if self.shows_settings(Section::Ringing) => ctx.request_repaint_after(rest),
                _ => self.popup_preview = None,
            }
        }
        let peer = self.partner().map(|peer| number_key(&number_of(&peer)));
        let picture = peer.and_then(|key| self.pictures_by_number.get(&key));
        self.caller_photo = picture.and_then(|(contact, link)| self.pictures.get(contact, link));
        match self.pictures.save_in() {
            Some(Duration::ZERO) => self.save_pictures(),
            Some(rest) => ctx.request_repaint_after(rest),
            None => {}
        }
        // The popup comes, changes and goes when the main window is drawn, which it is not by
        // itself while it is minimised or covered.
        if self.popup_shown != self.popup_call() && ctx.input(|i| i.viewport().visible()) == Some(false) {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            ctx.request_repaint();
        }
    }

    /// The popup for a call, a small window above all others in a corner of the
    /// main screen. It does not take the keyboard from the program the user works with.
    fn call_popup(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let content = self.popup_call();
        if let (Some(corner), Some(shown)) = (self.popup_corner, content.clone()) {
            // It slides in when it appears, and when the settings put it into another corner.
            if self.popup_shown.is_none() || self.popup_slide.as_ref().is_some_and(|slide| slide.corner != corner) {
                self.popup_slide = None;
            }
            let slide = self.popup_slide.get_or_insert_with(|| popup::Slide::new(corner));
            popup::show(ctx, frame, slide, shown, &self.popup_clicked);
            if self.popup_shown != content {
                ctx.request_repaint_of(popup::viewport());
            }
        }
        self.popup_shown = content;
    }

    /// Whether this is a number that no contact has. A caller without a number is not one.
    fn unknown_number(&self, number: &str) -> bool {
        let key = number_key(number);
        key.chars().any(|c| c.is_ascii_digit()) && !self.names_by_number.contains_key(&key)
    }

    /// The small window over the page that offers to save the number of the last caller.
    fn save_offer_window(&mut self, ctx: &egui::Context) {
        let Some(number) = self.save_offer.clone() else { return };
        // Saved in the meantime, by hand or by a directory sync: nothing left to offer.
        if !self.unknown_number(&number) {
            self.save_offer = None;
            return;
        }
        let (mut save, mut dismiss) = (false, false);
        egui::Window::new(tr!("Nummer speichern?", "Save number?"))
            .collapsible(false)
            .resizable(false)
            .default_width(210.0)
            .anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -36.0])
            .show(ctx, |ui| {
                ui.label(theme::bold(&number));
                ui.label(tr!("Nicht in den Kontakten.", "Not in the contacts."));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    save = ui.button(tr!("Speichern", "Save")).clicked();
                    dismiss = ui.button(tr!("Nein", "No")).clicked();
                });
            });
        if save {
            self.contact_form = Some(ContactForm::for_number(&number));
            self.page = Page::Contacts;
        }
        if save || dismiss {
            self.save_offer = None;
        }
    }

    /// Asks the server for the presence of these contacts (and no others).
    fn watch(&mut self, mut ids: Vec<String>) {
        ids.sort();
        ids.dedup();
        let mut current = self.watchlist.lock().unwrap();
        if *current != ids {
            *current = ids;
            if let Some(signal) = &self.watch_signal {
                let _ = signal.send(());
            }
        }
    }

    fn place_call(&mut self) {
        let number = self.dial.trim().to_string();
        if !number.is_empty() && self.state.registered && self.state.call.is_none() {
            self.send(Command::Call(number));
            // The field is free again, e.g. for the number to transfer the call to.
            self.dial.clear();
        }
    }

    fn poll_backend(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.backend else { return };
        let messages: Vec<Backend> = rx.try_iter().collect();
        for msg in messages {
            match msg {
                Backend::ChooseNumber(choices) => {
                    self.login.busy = false;
                    self.login.number_choices = choices;
                    self.backend = None;
                    self.commands = None;
                }
                Backend::LinkOpened(account) => {
                    self.backend = None;
                    self.login.busy = false;
                    (self.login.server, self.login.user) = (account.server, account.user);
                    (self.login.number, self.login.teleworker) = (account.number, None);
                    self.login.deployment = Some(account.access);
                    match account.password {
                        Some(password) => {
                            self.login.password = password;
                            self.start_login(ctx);
                        }
                        None => {
                            self.login.password.clear();
                            self.login.notice = Some(tr!("Der Link wurde angenommen. Bitte noch das Kennwort eingeben und anmelden.", "The link was accepted. Please enter the password and sign in.").into());
                        }
                    }
                }
                Backend::LoginFailed(error) => {
                    console(&trf!("Anmeldung fehlgeschlagen: {error}", "Login failed: {error}"));
                    self.pending_password = None;
                    // A stored extension may no longer exist; ask again next time.
                    self.login.number = None;
                    self.login.busy = false;
                    self.login.error = Some(error);
                    self.backend = None;
                    self.commands = None;
                }
                Backend::LoggedIn { number, acd, teleworker, can_switch, codecs } => {
                    self.take_profile_codecs(codecs);
                    // The server accepted the login: now it is worth remembering.
                    self.saved_password = self.pending_password.take().filter(|_| self.login.stay_logged_in);
                    self.persist();
                    self.logged_in = true;
                    self.start_agent(ctx);
                    self.login.busy = false;
                    self.number = number;
                    self.acd = acd;
                    self.teleworker = teleworker;
                    self.can_switch_account = can_switch;
                    self.status_line = Self::connecting_text(teleworker).into();
                }
                Backend::AccountSwitched { teleworker, codecs } => {
                    self.take_profile_codecs(codecs);
                    self.teleworker = teleworker;
                    self.status_line = self.offline.map_or(Self::connecting_text(teleworker), offline_text).into();
                    self.on_state(Snapshot::default(), ctx);
                }
                Backend::Offline(end) => self.offline = Some(end),
                Backend::ConnectionLost(text) => {
                    self.status_line = text;
                    self.on_state(Snapshot::default(), ctx);
                }
                Backend::Statuses(list) => self.statuses = list,
                Backend::CurrentStatus(status) => {
                    self.own_message.on_server(status.message.clone());
                    self.current_status = Some(status);
                }
                Backend::StatusSettings(reply) => self.status_page.on_reply(reply),
                Backend::OwnNumbers(reply) => self.numbers_page.on_reply(reply),
                Backend::StatusFromTeams(from_teams) => self.status_from_teams = Some(from_teams),
                Backend::StatusError(text) => self.status_line = format!("Status: {text}"),
                Backend::MessageError(text) => {
                    self.own_message.on_refused();
                    self.status_line = trf!("Persönliche Nachricht: {text}", "Personal message: {text}");
                }
                Backend::EventChannel => self.status_line = tr!("Ereigniskanal zum MiCollab-Server verbunden.", "Event channel to the MiCollab server connected.").into(),
                Backend::Call(notice) => {
                    let own_phone = self.number.as_ref() == Some(&notice.device);
                    self.send(Command::Notice { notice, own_phone });
                }
                Backend::CallEvent(event) => self.on_call_event(&event),
                Backend::CallControl(done) => {
                    self.call_asked = None;
                    if let Err(e) = done {
                        self.handing_over = false;
                        self.status_line = trf!("Telefonanlage: {e}", "PBX: {e}");
                    }
                }
                Backend::ContactPresence { id, presence } => {
                    self.contact_presence.insert(id, presence);
                }
                Backend::Directory { contacts, deleted, timestamp, full } => {
                    self.merge_directory(contacts, deleted, timestamp, full);
                    self.status_line = trf!("Verzeichnis abgeglichen: {} Kontakte.", "Directory synchronised: {} contacts.", self.contacts.len());
                }
                Backend::Groups(groups) => {
                    self.groups = groups;
                    self.contact_group = self.contact_group.filter(|i| *i < self.groups.len());
                }
                Backend::SignedOff => self.signed_off = Some(Instant::now()),
                Backend::Picture(loaded) => self.pictures.on_loaded(loaded),
                Backend::DirectoryError(text) => {
                    self.directory_loading = false;
                    self.status_line = trf!("Verzeichnis: {text}", "Directory: {text}");
                }
                Backend::Profile { first_name, last_name } => self.user_name = format!("{first_name} {last_name}").trim().to_string(),
                Backend::Presence(p) => {
                    // The notification names the status, so the drop-down can follow at once.
                    if let Some(status) = self.statuses.iter().find(|s| s.id == p.status_id) {
                        self.current_status = Some(status.clone());
                    }
                    self.own_message.on_server(p.message.clone());
                    self.presence = Some(p);
                }
                Backend::Ua(Event::Log(line)) => {
                    // Written at once, so that a message that comes twice is shown twice.
                    console(&line);
                    self.echoed_status = line.clone();
                    self.status_line = line;
                }
                Backend::Ua(Event::State(state)) => self.on_state(state, ctx),
            }
        }
    }

    /// Takes over a new state and keeps the call history up to date.
    fn on_state(&mut self, new: Snapshot, ctx: &egui::Context) {
        for call in new.calls() {
            let connected = matches!(call.phase, CallPhase::Active | CallPhase::Held);
            if let Some(t) = self.tracked.iter_mut().find(|t| t.id == call.id) {
                t.peer = call.peer.clone(); // the name may arrive after the number
                if t.connected.is_none() && connected {
                    t.connected = Some(Instant::now());
                }
                continue;
            }
            self.popup_closed = false;
            self.tracked.push(Tracked {
                id: call.id,
                peer: call.peer.clone(),
                incoming: call.incoming,
                started: chrono::Local::now(),
                connected: connected.then(Instant::now),
                forwarded: false,
            });
            if call.phase == CallPhase::Incoming {
                // Make sure a ringing call is noticed. With the popup the window stays where
                // it is, so the user is not torn out of another program.
                self.page = Page::Phone;
                if self.popup_corner.is_none() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical));
            }
        }
        let (there, over) = std::mem::take(&mut self.tracked).into_iter().partition(|t| new.calls().any(|call| call.id == t.id));
        self.tracked = there;
        for t in over {
            self.add_to_history(t);
        }
        if self.state.call.is_some() && new.call.is_none() {
            self.lines.clear();
            self.call_asked = None;
            // The end of the call may be here before the word of the server that it was
            // handed over.
            let forwarded = std::mem::take(&mut self.handing_over);
            if let Some(t) = self.consulted.take() {
                self.add_to_history(Tracked { forwarded, ..t });
            }
        }
        self.state = new;
    }

    /// Follows the calls of an agent, of which SIP shows one only.
    fn on_call_event(&mut self, event: &cti::CallEvent) {
        if !self.acd || self.number.as_ref() != Some(&event.device) {
            return;
        }
        if self.state.call.is_none() && event.starts_call() {
            self.lines.clear(); // whatever is left of earlier calls is over
        }
        let change = self.lines.on_event(event);
        if change == Some(cti::Change::FirstLeft)
            && let Some(second) = self.consulted.take()
        {
            // The one consulted takes the place of the first in the call that SIP knows.
            self.send(Command::Partner(second.peer.clone()));
            let id = self.state.call.as_ref().map(|call| call.id);
            if let Some(t) = self.tracked.iter_mut().find(|t| Some(t.id) == id) {
                let first = std::mem::replace(t, Tracked { id: t.id, ..second });
                self.add_to_history(first);
            }
        }
        match self.lines.consultation() {
            Some((_, second)) => {
                let new = || Tracked { id: 0, peer: String::new(), incoming: false, started: chrono::Local::now(), connected: None, forwarded: false };
                let t = self.consulted.get_or_insert_with(new);
                (t.peer, t.connected) = (second.peer(), second.connected);
            }
            None => {
                if let Some(t) = self.consulted.take() {
                    self.handing_over = false;
                    self.add_to_history(Tracked { forwarded: change == Some(cti::Change::Transferred), ..t });
                }
            }
        }
    }

    /// Asks the telephone system to do something with a call, one thing at a time.
    fn ask(&mut self, request: Option<cti::Request>) {
        if self.waits_for_server() {
            return;
        }
        if let (Some(request), Some(tx)) = (request, &self.call_requests)
            && tx.try_send(request).is_ok()
        {
            self.call_asked = Some(Instant::now());
        }
    }

    /// Hands the call to this number without asking there first.
    fn transfer(&mut self, target: String) {
        if self.acd {
            self.lines.hands_over_to(&ua::dialable(&target));
            self.handing_over = true;
        }
        self.send(Command::Transfer(target));
    }

    fn waits_for_server(&self) -> bool {
        self.call_asked.is_some_and(|at| at.elapsed() < CALL_ANSWER)
    }

    /// The partner the user is connected with, of two.
    fn line_in_use(&self) -> Option<&cti::Line> {
        Some(self.lines.in_use_and_waiting()?.0)
    }

    /// The other side of the call that is shown.
    fn partner(&self) -> Option<String> {
        let call = self.state.call.as_ref()?;
        Some(self.line_in_use().map_or_else(|| call.peer.clone(), cti::Line::peer))
    }

    /// Ends the call that is shown. Somebody who waits meanwhile stays.
    fn hang_up(&mut self) {
        match self.lines.end_current() {
            Some(request) => self.ask(Some(request)),
            None => self.send(Command::Hangup),
        }
    }

    /// What is known about the call that is shown.
    fn shown(&self) -> Option<&Tracked> {
        let call = self.state.call.as_ref()?;
        self.tracked.iter().find(|t| t.id == call.id)
    }

    /// Writes down a call that is over.
    fn add_to_history(&mut self, t: Tracked) {
        let entry = HistoryEntry {
            peer: t.peer,
            incoming: t.incoming,
            answered: t.connected.is_some(),
            forwarded: t.forwarded && t.connected.is_none(),
            started: t.started,
            duration: t.connected.map(|c| c.elapsed()),
        };
        // A missed call is counted unless the history is on screen and shows it anyway.
        if entry.incoming && !entry.answered && self.page != Page::History {
            self.missed_calls += 1;
        }
        // After a call that was taken, offer to save a caller the contacts do not know.
        if entry.incoming && entry.answered {
            let number = number_of(&entry.peer);
            if self.unknown_number(&number) {
                self.save_offer = Some(number);
            }
        }
        self.ensure_store();
        if let Some(Err(e)) = self.store.as_ref().map(|s| s.add_call(&entry.to_record())) {
            self.status_line = trf!("Verlauf konnte nicht gespeichert werden: {e:#}", "The history could not be saved: {e:#}");
        }
        self.history.push(entry);
    }

    /// The mark for the status and a note about the phone state. Like in the MiCollab client
    /// the phone state wins over the chosen status: busy while in a call, blinking while it
    /// rings.
    fn status(&self) -> (Mark, &'static str) {
        match (&self.state.call, self.state.registered) {
            (Some(call), _) => match call.phase {
                CallPhase::Incoming => (Mark::Ringing, tr!("Eingehender Anruf", "Incoming call")),
                CallPhase::Dialing => (Mark::Ringing, tr!("Ruft an", "Calling")),
                CallPhase::Active => (Mark::Busy, tr!("Im Gespräch", "In a call")),
                CallPhase::Held => (Mark::Busy, tr!("Gehalten", "On hold")),
            },
            (None, false) => (Mark::Offline, tr!("Telefon nicht verbunden", "Phone not connected")),
            // The server's view of our presence decides, as in the MiCollab client.
            (None, true) => match (self.presence.as_ref().map(Presence::indicator), &self.current_status) {
                (Some(indicator), _) => {
                    let mark = Mark::of(indicator);
                    (mark, if matches!(mark, Mark::DoNotDisturb | Mark::Offline) { mark.label() } else { "" })
                }
                // No presence from the server yet: estimate from the chosen status.
                (None, Some(s)) if !s.available_for_calls => (Mark::Busy, ""),
                (None, Some(s)) if s.im_status.eq_ignore_ascii_case("away") => (Mark::Away, ""),
                (None, _) => (Mark::Available, ""),
            },
        }
    }

    /// Signs the phone off at the telephone system, or in again. The connection to MiCollab
    /// stays, with contacts and statuses.
    fn toggle_connection(&mut self) {
        if self.offline.take().is_some() {
            self.send(Command::Connect);
            self.status_line = Self::connecting_text(self.teleworker).into();
        } else {
            self.send(Command::Disconnect);
            self.status_line = tr!("Trenne das Telefon ...", "Disconnecting the phone ...").into();
        }
    }

    /// Whether the status is managed in Microsoft Teams and cannot be chosen here.
    fn teams_manages_status(&self) -> bool {
        self.status_from_teams.unwrap_or_else(|| self.current_status.as_ref().is_some_and(|s| s.from_teams))
    }

    /// The user's name with the status dot before it. A click opens the list of statuses, or
    /// a note if they are managed in Teams.
    fn own_status(&mut self, ui: &mut egui::Ui, width: f32) {
        let palette = Palette::of(ui);
        let (mark, note) = self.status();
        let name = if self.user_name.is_empty() { self.login.user.clone() } else { self.user_name.clone() };
        let (dot, arrow) = (18.0, 20.0);
        let text = egui::WidgetText::from(theme::bold(&name).size(13.0)).into_galley(ui, Some(egui::TextWrapMode::Truncate), width - dot - arrow, egui::TextStyle::Body);
        let (rect, response) = ui.allocate_exact_size(egui::vec2(dot + text.size().x + arrow, 28.0), egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(rect.expand2(egui::vec2(6.0, 0.0)), theme::RADIUS, palette.surface_hovered);
        }
        if self.status_signs {
            // A little further left than the dot, so that the name stays above the message.
            mark.draw_sign(ui, egui::pos2(rect.left() + 6.0, rect.center().y));
        } else {
            mark.dot(ui, egui::pos2(rect.left() + 4.0, rect.center().y), 4.0);
        }
        let place = egui::pos2(rect.left() + dot, rect.center().y - text.size().y / 2.0);
        ui.painter().galley(place, text, palette.strong);
        theme::icon_at(ui, egui::pos2(rect.right() - 8.0, rect.center().y), ICON_KEYBOARD_ARROW_DOWN, 14.0, palette.muted);

        let teams = self.teams_manages_status();
        let status = match &self.current_status {
            Some(s) if teams => micollab::teams_status_name(&s.name),
            Some(s) => &s.name,
            None => tr!("Status unbekannt", "Status unknown"),
        };
        let mut hover = format!("{name}\n{status}");
        if !note.is_empty() {
            hover.push_str(&format!(" · {note}"));
        }
        let response = response.on_hover_text(hover).on_hover_cursor(egui::CursorIcon::PointingHand);

        let mut chosen = None;
        let mut toggle = false;
        let mut menu = egui::Popup::menu(&response);
        if self.demo_status_menu {
            menu = menu.open(true);
        }
        menu.show(|ui| {
            ui.set_width(240.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (label, hint) = match self.offline {
                        Some(_) => (tr!("Verbinden", "Connect"), tr!("Das Telefon hier wieder anmelden. Ein anderer Client wird dabei möglicherweise getrennt.", "Sign the phone in here again. Another client may be disconnected by this.")),
                        None => (tr!("Trennen", "Disconnect"), tr!("Das Telefon hier abmelden, z. B. um einen anderen Client zu verwenden. miphone bleibt geöffnet.", "Sign the phone off here, e.g. to use another client. miphone stays open.")),
                    };
                    // A menu draws its buttons without a frame; this one is no entry of the menu.
                    let button = match self.offline {
                        Some(_) => egui::Button::new(egui::RichText::new(label).color(egui::Color32::WHITE)).fill(theme::CONFIRM),
                        None => egui::Button::new(label).fill(palette.surface).stroke(egui::Stroke::new(1.0, palette.control)),
                    };
                    let button = ui.add_enabled(self.state.call.is_none(), button);
                    toggle = button.on_hover_text(hint).on_disabled_hover_text(tr!("Während eines Anrufs nicht möglich", "Not possible during a call")).clicked();
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| ui.add(egui::Label::new(theme::bold(&name)).truncate()));
                });
            });
            ui.separator();
            if let Some(end) = self.offline {
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| ui.label(offline_text(end)));
                ui.separator();
            }
            if teams {
                // A menu would stretch the lines to its full width.
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.label(tr!(
                        "Der Status wird von Microsoft Teams verwaltet und kann nur dort geändert werden.",
                        "The status is managed by Microsoft Teams and can only be changed there."
                    ));
                });
                return;
            }
            if self.statuses.is_empty() {
                ui.label(egui::RichText::new(tr!("Statusliste nicht verfügbar", "The list of statuses is not available")).weak());
            }
            for status in &self.statuses {
                let selected = self.current_status.as_ref().is_some_and(|c| c.id == status.id);
                if ui.add(egui::Button::selectable(selected, &status.name)).clicked() {
                    if !selected {
                        chosen = Some(status.clone());
                    }
                    ui.close();
                }
            }
        });
        if toggle {
            self.toggle_connection();
        }
        if let Some(status) = chosen {
            if let Some(tx) = &self.status_choice {
                let _ = tx.try_send(OwnChange::Status(status.id.clone()));
            }
            // Shown at once; the next message from the server confirms or corrects it.
            self.current_status = Some(status);
        }
    }

    /// The user's name and, below it, their personal message once the server has told it.
    fn own_lines(&mut self, ui: &mut egui::Ui) {
        let area = ui.available_rect_before_wrap();
        let (name, message) = (28.0, 20.0);
        let height = if self.own_message.known() { name + message } else { name };
        let top = egui::Rect::from_min_size(egui::pos2(area.left(), area.center().y - height / 2.0), egui::vec2(area.width(), name));
        ui.scope_builder(egui::UiBuilder::new().max_rect(top), |ui| self.own_status(ui, top.width()));
        let below = egui::Rect::from_min_size(top.left_bottom(), egui::vec2(area.width(), message));
        if let Some(text) = self.own_message.show(ui, below) {
            let sent = self.status_choice.as_ref().is_some_and(|tx| tx.try_send(OwnChange::Message(text)).is_ok());
            if !sent {
                self.own_message.on_refused();
            }
        }
    }

    // ----- screens ------------------------------------------------------------------------

    fn login_screen(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::CentralPanel::default().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(60.0);
                ui.heading("miphone");
                ui.label(tr!("Anmeldung am MiCollab-Server", "Sign in to the MiCollab server"));
                ui.add_space(24.0);
                let width = 280.0;
                let enabled = !self.login.busy;
                let server = ui.add_enabled(enabled, egui::TextEdit::singleline(&mut self.login.server).hint_text("Server").desired_width(width));
                ui.add_space(6.0);
                let user = ui.add_enabled(enabled, egui::TextEdit::singleline(&mut self.login.user).hint_text(tr!("Benutzername", "User name")).desired_width(width));
                if server.changed() || user.changed() {
                    // Another account: what is remembered of the last one or an open question no longer applies.
                    self.login.deployment = None;
                    self.login.number = None;
                    self.login.number_choices.clear();
                    self.pending_password = None;
                }
                ui.add_space(6.0);
                let password = ui.add_enabled(
                    enabled,
                    egui::TextEdit::singleline(&mut self.login.password).hint_text(tr!("Kennwort", "Password")).password(true).desired_width(width),
                );
                ui.add_space(8.0);
                ui.add_enabled_ui(enabled, |ui| stay_logged_in(ui, &mut self.login.stay_logged_in));
                ui.add_space(10.0);
                let complete = !self.login.server.trim().is_empty() && !self.login.user.trim().is_empty() && !self.login.password.is_empty();
                let enter = password.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let clicked = ui.add_enabled(enabled && complete, egui::Button::new(egui::RichText::new(tr!("Anmelden", "Sign in")).color(egui::Color32::WHITE)).fill(theme::CONFIRM).min_size(egui::vec2(width, 34.0))).clicked();
                if (clicked || enter) && enabled && complete {
                    self.start_login(&ctx);
                }
                ui.add_space(6.0);
                let by_link = ui
                    .add_enabled(enabled, egui::Link::new(tr!("Mit Link anmelden", "Sign in with a link")))
                    .on_hover_text(tr!("Mit dem Link aus der Willkommens-Mail von MiCollab, ohne Server und Kennwort einzugeben.", "With the link from the MiCollab welcome mail, without entering server and password."));
                if by_link.clicked() {
                    self.login.link = Some(LinkForm::default());
                }
                if !self.login.number_choices.is_empty() {
                    ui.add_space(14.0);
                    ui.label(tr!("Dieses Konto hat mehrere Nebenstellen.\nWelche soll miphone verwenden?", "This account has several extensions.\nWhich one shall miphone use?"));
                    ui.add_space(6.0);
                    let mut chosen = None;
                    for choice in &self.login.number_choices {
                        let text = if choice.label.is_empty() { choice.number.clone() } else { format!("{}  –  {}", choice.number, choice.label) };
                        let mut button = ui.add(egui::Button::new(text).min_size(egui::vec2(width, 30.0)));
                        if choice.softphone {
                            button = button.on_hover_text(tr!("Vom Server als Softphone geführt", "Listed as softphone by the server"));
                        }
                        if button.clicked() {
                            chosen = Some(choice.number.clone());
                        }
                    }
                    if let (Some(number), Some(password)) = (chosen, self.pending_password.clone()) {
                        self.login.number = Some(number);
                        self.login.password = password;
                        self.start_login(&ctx);
                    }
                }
                ui.add_space(12.0);
                if self.login.busy {
                    ui.horizontal(|ui| {
                        ui.add_space((ui.available_width() - 200.0).max(0.0) / 2.0);
                        ui.spinner();
                        ui.label(tr!("Bereitstellung wird abgerufen ...", "Fetching the deployment ..."));
                    });
                }
                if let Some(error) = &self.login.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                if let Some(notice) = &self.login.notice {
                    ui.label(egui::RichText::new(notice).weak());
                }

                // At the very bottom: delete everything miphone has saved.
                ui.add_space((ui.available_height() - 34.0).max(12.0));
                let red = ui.visuals().error_fg_color;
                if self.login.confirm_reset {
                    ui.horizontal(|ui| {
                        ui.add_space((ui.available_width() - 330.0).max(0.0) / 2.0);
                        ui.label(tr!("Alle gespeicherten Daten löschen?", "Delete all saved data?"));
                        if ui.add(egui::Button::new(egui::RichText::new(tr!("Löschen", "Delete")).color(red)).frame(false)).clicked() {
                            self.reset_everything(&ctx);
                        }
                        if ui.add(egui::Button::new(tr!("Abbrechen", "Cancel")).frame(false)).clicked() {
                            self.login.confirm_reset = false;
                        }
                    });
                } else {
                    let reset = ui
                        .add_enabled(enabled, egui::Button::new(egui::RichText::new(tr!("Zurücksetzen", "Reset")).color(red)).frame(false))
                        .on_hover_text(tr!("Löscht Einstellungen, gespeichertes Kennwort, Verlauf und Verzeichnis von diesem Rechner.", "Deletes settings, saved password, history and directory from this computer."));
                    if reset.clicked() {
                        self.login.confirm_reset = true;
                    }
                }
            });
        });
    }

    /// Asks for the deployment link from the mail.
    fn link_window(&mut self, ctx: &egui::Context) {
        let Some(form) = &mut self.login.link else { return };
        let (mut submit, mut cancel) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("link")).show(ctx, |ui| {
            ui.set_width(280.0);
            ui.heading(tr!("Mit Link anmelden", "Sign in with a link"));
            ui.add_space(6.0);
            ui.label(tr!(
                "Den Link in der Willkommens-Mail nicht öffnen, sondern kopieren und hier einfügen. Er lässt sich eventuell nur einmal verwenden.",
                "Do not open the link in the welcome mail, but copy it and paste it here. It may work only once."
            ));
            ui.add_space(6.0);
            let field = ui.add(egui::TextEdit::singleline(&mut form.text).hint_text("https://…/edduriredirect?token=…").desired_width(f32::INFINITY));
            if field.changed() {
                form.invalid = false;
            }
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if enter || ui.memory(|m| m.focused().is_none()) {
                field.request_focus();
            }
            if form.invalid {
                ui.colored_label(ui.visuals().error_fg_color, tr!("Das ist kein Anmeldelink eines MiCollab-Servers.", "This is no sign-in link of a MiCollab server."));
            }
            ui.add_space(6.0);
            stay_logged_in(ui, &mut self.login.stay_logged_in);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                submit = ui.add_enabled(!form.text.trim().is_empty(), egui::Button::new(tr!("Anmelden", "Sign in"))).clicked() || enter;
                cancel = ui.button(tr!("Abbrechen", "Cancel")).clicked();
            });
        });
        if cancel || modal.should_close() {
            self.login.link = None;
        } else if submit {
            match provision::parse_deploy_link(&form.text) {
                Some(link) => {
                    self.login.link = None;
                    self.open_link(ctx, link);
                }
                None => form.invalid = true,
            }
        }
    }

    fn main_screen(&mut self, ui: &mut egui::Ui) {
        // The sidebar comes first, so it takes the whole height of the window; header and
        // status bar share what is left beside it.
        let palette = Palette::of(ui);
        let chrome = egui::Frame::new().fill(palette.chrome);
        egui::Panel::left("sidebar").resizable(false).exact_size(NAV_SIZE.x).frame(chrome).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.add_space(5.0);
            for (page, icon, label) in [(Page::Phone, ICON_CALL, tr!("Telefon", "Phone")), (Page::Contacts, ICON_PEOPLE, tr!("Kontakte", "Contacts")), (Page::History, ICON_HISTORY, tr!("Verlauf", "History"))] {
                self.nav_entry(ui, page, icon, label, label);
            }
            if self.agent.active() {
                self.nav_entry(ui, Page::Team, ICON_GROUPS, "Team", tr!("Team im Contact Center", "Team in the contact center"));
            } else if self.page == Page::Team {
                self.page = Page::Phone;
            }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                ui.add_space(5.0);
                if nav_button(ui, false, ICON_LOGOUT, tr!("Abmelden", "Sign out"), tr!("Abmelden", "Sign out")).clicked() {
                    self.logout();
                }
                self.nav_entry(ui, Page::Settings, ICON_SETTINGS, tr!("Einstell.", "Settings"), tr!("Einstellungen", "Settings"));
            });
        });

        egui::Panel::top("header").exact_size(54.0).frame(chrome.inner_margin(egui::Margin::symmetric(14, 0))).show(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let number = self.number.as_deref().unwrap_or("–");
                ui.label(egui::RichText::new(number).monospace().size(12.0).color(palette.soft)).on_hover_text(tr!("Nebenstelle", "Extension"));
                if self.agent.active() {
                    ui.add_space(4.0);
                    self.agent.button(ui, self.status_signs);
                    ui.add_space(4.0);
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    self.own_lines(ui);
                });
            });
        });

        let footer = egui::Frame::new().fill(palette.page).inner_margin(egui::Margin { left: 8, right: 8, top: 0, bottom: 8 });
        egui::Panel::bottom("statusbar").show_separator_line(false).frame(footer).show(ui, |ui| {
            let line = egui::Label::new(egui::RichText::new(&self.status_line).monospace().size(9.0).color(palette.muted));
            // All above it would move up if a long name took a second line just when it rings.
            let line = if self.rings() { line.truncate() } else { line };
            ui.vertical_centered(|ui| ui.add(line));
        });

        egui::CentralPanel::default().show(ui, |ui| match self.page {
            Page::Phone => self.phone_page(ui),
            Page::Contacts => self.contacts_page(ui),
            Page::History => self.history_page(ui),
            Page::Team => team::page(ui, &self.agent, self.last_name_first, self.status_signs),
            Page::Settings => self.settings_page(ui),
        });
        let ctx = ui.ctx().clone();
        self.save_offer_window(&ctx);
    }

    /// An entry of the sidebar that shows a page. `short` is written below the icon, `label`
    /// is its whole name.
    fn nav_entry(&mut self, ui: &mut egui::Ui, page: Page, icon: MaterialIcon, short: &str, label: &str) {
        // Looking at the history takes note of the missed calls.
        if self.page == Page::History {
            self.missed_calls = 0;
        }
        let button = nav_button(ui, self.page == page, icon, short, label);
        if page == Page::History && self.missed_calls > 0 {
            // A badge with the number of missed calls on the corner of the icon.
            let palette = Palette::of(ui);
            let badge = egui::Rect::from_center_size(button.rect.center() + egui::vec2(13.0, -15.0), egui::vec2(15.0, 15.0));
            let count = if self.missed_calls > 9 { "9+".to_string() } else { self.missed_calls.to_string() };
            ui.painter().rect_filled(badge, theme::RADIUS, palette.amber);
            ui.painter().text(badge.center(), egui::Align2::CENTER_CENTER, count, egui::FontId::proportional(9.5), palette.on_amber);
        }
        if button.clicked() {
            self.page = page;
            // The settings always open with their overview.
            self.settings = settings::View::default();
        }
    }

    /// One key of the dial pad: a tone during a call, otherwise a digit of the number.
    fn press_key(&mut self, digit: char, in_call: bool) {
        if in_call {
            self.send(Command::Dtmf(digit.to_string()));
        } else {
            self.dial.push(digit);
        }
    }

    /// The number being dialled: a large field with the key that deletes the last digit.
    /// Returns the text field and the area the whole takes.
    fn dial_field(&mut self, ui: &mut egui::Ui) -> (egui::Response, egui::Rect) {
        let palette = Palette::of(ui);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(PAD_WIDTH, DIAL_HEIGHT), egui::Sense::hover());
        let background = ui.painter().add(egui::Shape::Noop);
        let font = egui::FontId::monospace(18.0);
        let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _width: f32| theme::spaced(ui, text.as_str().to_owned(), egui::FontId::monospace(18.0), palette.amber, 1.0);
        let inner = egui::Rect::from_min_max(rect.min + egui::vec2(16.0, 0.0), rect.max - egui::vec2(46.0, 0.0));
        let edit = egui::TextEdit::singleline(&mut self.dial)
            .hint_text(egui::RichText::new(tr!("Nummer", "Number")).font(egui::FontId::proportional(15.0)).color(palette.muted))
            .font(font)
            .layouter(&mut layouter)
            .align(egui::Align2::LEFT_CENTER)
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::ZERO)
            .desired_width(inner.width())
            .min_size(inner.size());
        let field = ui.place(inner, edit);
        let border = if field.has_focus() { palette.accent } else { palette.border };
        ui.painter().set(background, egui::epaint::RectShape::new(rect, theme::RADIUS, palette.field, egui::Stroke::new(1.0, border), egui::StrokeKind::Inside));

        if !self.dial.is_empty() {
            let key = egui::Rect::from_center_size(egui::pos2(rect.right() - 26.0, rect.center().y), egui::vec2(34.0, 34.0));
            let label = tr!("Letzte Ziffer löschen", "Delete the last digit");
            let delete = ui.interact(key, ui.scope_id().with("backspace"), egui::Sense::click()).on_hover_text(label);
            delete.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
            let marked = delete.hovered() || delete.has_focus();
            theme::icon_at(ui, key.center(), ICON_BACKSPACE, 20.0, if marked { palette.accent } else { palette.soft });
            if delete.clicked() {
                self.dial.pop();
            }
        }
        (field, rect)
    }

    /// The contacts whose number begins with what was typed, below the field. A click calls
    /// one; during a call it only takes the number, to transfer the call to.
    fn suggestion_list(&mut self, ui: &egui::Ui, field: egui::Rect) {
        // The list covers the first keys. While the number is clicked together on them it
        // stays away, or the next click would call somebody.
        if self.pad_entry || self.closing.is_some() {
            return;
        }
        if self.suggestions.as_ref().is_none_or(|(number, _)| *number != self.dial) {
            let found = suggestions(self.own_contacts.iter().chain(&self.contacts).chain(&self.phone_book), &self.dial);
            self.suggestions = Some((self.dial.clone(), found));
        }
        let Some((_, found)) = self.suggestions.as_mut().filter(|(_, found)| !found.is_empty()) else { return };
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            found.clear();
            return;
        }
        let palette = Palette::of(ui);
        let mut chosen = None;
        egui::Area::new(egui::Id::unique("suggestions")).order(egui::Order::Middle).fixed_pos(field.left_bottom() + egui::vec2(0.0, 4.0)).show(ui.ctx(), |ui| {
            let frame = egui::Frame::new().fill(palette.raised).stroke(egui::Stroke::new(1.0, palette.border)).corner_radius(theme::RADIUS).shadow(palette.shadow());
            frame.show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for suggestion in found.iter() {
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(field.width() - 2.0, 31.0), egui::Sense::click());
                    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{} {}", suggestion.name, suggestion.number)));
                    if response.hovered() || response.has_focus() {
                        ui.painter().rect_filled(rect, theme::RADIUS, palette.surface_hovered);
                    }
                    let middle = |galley: &egui::Galley| rect.center().y - galley.size().y / 2.0;
                    theme::icon_at(ui, egui::pos2(rect.right() - 18.0, rect.center().y), ICON_CALL, 15.0, palette.accent);
                    let number = ui.painter().layout_no_wrap(suggestion.number.clone(), egui::FontId::monospace(11.0), palette.soft);
                    let left = rect.right() - 34.0 - number.size().x;
                    let name = egui::WidgetText::from(egui::RichText::new(&suggestion.name).size(12.5)).into_galley(ui, Some(egui::TextWrapMode::Truncate), left - rect.left() - 20.0, egui::TextStyle::Body);
                    ui.painter().galley(egui::pos2(left, middle(&number)), number, palette.soft);
                    ui.painter().galley(egui::pos2(rect.left() + 12.0, middle(&name)), name, palette.strong);
                    if response.clicked() {
                        chosen = Some(suggestion.number.clone());
                    }
                }
            });
        });
        if let Some(number) = chosen {
            self.suggestions = Some((number.clone(), Vec::new()));
            self.dial = number;
            self.place_call();
        }
    }

    fn phone_page(&mut self, ui: &mut egui::Ui) {
        let summary = self.day_summary_lines();
        let summary_height = summary_height(ui, &summary);
        // What stays free below the keys for a pet that keeps its room.
        let kept = self.kept_room().map(|room| ui.spacing().item_spacing.y + WIDGET_GAP + room + summary_height);
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(KEY_GAP, 0.0);
            let call = self.state.call.clone();
            if let Some(call) = &call {
                ui.add_space(4.0);
                self.call_card(ui, call);
                ui.add_space(12.0);
            }
            let in_call = call.as_ref().is_some_and(|c| matches!(c.phase, CallPhase::Active | CallPhase::Held));

            // In a low window the keys give way; in a high one there is some room above.
            let below = if call.is_none() { 26.0 + theme::CALL_BUTTON } else { 0.0 };
            let room = ui.available_height() - DIAL_HEIGHT - 14.0 - 3.0 * KEY_GAP - below - 12.0;
            // The widget below them takes what is left: the pad stays in its place with any.
            let mut key = egui::vec2(KEY_SIZE.x, (room / 4.0).clamp(34.0, KEY_SIZE.y).floor());
            if call.is_none() {
                ui.add_space(((room - 4.0 * key.y - 34.0) / 2.0).clamp(0.0, 44.0).floor());
            }

            let (field, dial) = self.dial_field(ui);
            if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                self.place_call();
            }
            ui.add_space(14.0);
            if let Some(kept) = kept {
                key.y = key.y.min(((ui.available_height() - 3.0 * KEY_GAP - kept) / 4.0).floor()).max(34.0);
            }

            // Digits typed on the keyboard act like the keys below, wherever the focus is. With the
            // focus in the field the field takes the text itself; the keys still show the press.
            // There is no tone for a +, so during a call only the field takes it.
            let now = ui.input(|i| i.time);
            let plus = !in_call || field.has_focus();
            let (typed, backspace, enter) = ui.input(|i| {
                let typed: Vec<char> = i
                    .events
                    .iter()
                    .filter_map(|e| if let egui::Event::Text(t) = e { Some(t.chars()) } else { None })
                    .flatten()
                    .filter(|c| c.is_ascii_digit() || matches!(c, '*' | '#') || (*c == '+' && plus))
                    .collect();
                (typed, i.key_pressed(egui::Key::Backspace), i.key_pressed(egui::Key::Enter))
            });
            let elsewhere = ui.memory(|m| m.focused().is_some_and(|id| id != field.id)) || egui::Popup::is_any_open(ui.ctx());
            self.typed_keys.retain(|(_, until)| *until > now);
            if !elsewhere {
                // After the field has taken the characters, so that they go as well.
                if self.pad_decimal_twice(ui) {
                    self.dial.clear();
                }
                if !typed.is_empty() {
                    self.pad_entry = false;
                }
                for &c in &typed {
                    // Only the key typed last is lit, so fast typing leaves no trail of earlier keys.
                    self.typed_keys.clear();
                    self.typed_keys.push((c, now + KEY_FLASH));
                    if !field.has_focus() {
                        self.press_key(c, in_call);
                    }
                }
                if !field.has_focus() && !field.lost_focus() {
                    if backspace {
                        self.dial.pop();
                    }
                    if enter && self.state.call.is_none() {
                        self.place_call();
                    }
                }
            }
            if !self.typed_keys.is_empty() {
                // Repaint at once rather than after a timer: timers on Windows are too coarse for this.
                ui.ctx().request_repaint();
            }

            let top = ui.cursor().top();
            for (index, row) in KEYS.into_iter().enumerate() {
                if index > 0 {
                    ui.add_space(KEY_GAP);
                }
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - PAD_WIDTH) / 2.0).max(0.0));
                    for (digit, letters) in row {
                        let lit = self.typed_keys.iter().any(|(c, _)| *c == digit || (*c == '+' && digit == '0'));
                        let name = digit.to_string();
                        let button = Tile { sign: Sign::Digit(digit), caption: letters, name: &name, lit, fill: None }.show(ui, key);
                        if digit == '0' && !in_call {
                            self.hold_for_plus(ui, &button);
                        }
                        if button.clicked() && !(digit == '0' && self.plus_given) {
                            self.pad_entry = true;
                            self.press_key(digit, in_call);
                        }
                        if digit == '0' && !button.is_pointer_button_down_on() {
                            self.plus_given = false;
                        }
                    }
                });
            }
            let pad = egui::Rect::from_x_y_ranges(dial.x_range(), top..=ui.cursor().top());
            if !ui.input(|i| i.pointer.hover_pos()).is_some_and(|at| pad.contains(at)) {
                self.pad_entry = false;
            }

            if call.is_none() {
                ui.add_space(26.0);
                let can_call = self.state.registered && !self.dial.trim().is_empty();
                let button = ui.add_enabled_ui(can_call, |ui| theme::call_button(ui, ICON_CALL, tr!("Anrufen", "Call"))).inner;
                if button.on_hover_text(tr!("Anrufen", "Call")).clicked() {
                    self.place_call();
                }
            }
            self.suggestion_list(ui, dial);
        });
        self.below_pad(ui, summary_height);
        // Left out when the window is too low to have room for it.
        if ui.available_height() >= summary_height {
            day_summary(ui, &summary);
        }
        if self.shown().is_some_and(|t| t.connected.is_some()) {
            // Keeps the call timer running, and the bars moving while there is something to see.
            let seen = ui.input(|i| i.viewport().visible()) != Some(false);
            let moving = seen && self.state.call.as_ref().is_some_and(|c| c.phase == CallPhase::Active);
            ui.ctx().request_repaint_after(match (moving, self.software) {
                (false, _) => Duration::from_millis(500),
                (true, true) => levels::SOFTWARE_FRAME,
                (true, false) => levels::FRAME,
            });
        }
    }

    /// Whether the decimal key of the number pad was pressed for the second time in a row.
    fn pad_decimal_twice(&mut self, ui: &egui::Ui) -> bool {
        let mut twice = false;
        ui.input(|i| {
            for event in &i.events {
                let egui::Event::Key { key, physical_key, pressed: true, repeat: false, .. } = event else { continue };
                let decimal = is_pad_decimal(*key, *physical_key);
                let second = decimal && self.pad_decimal.is_some_and(|first| i.time - first <= DOUBLE_PRESS);
                twice |= second;
                self.pad_decimal = (decimal && !second).then_some(i.time);
            }
        });
        twice
    }

    /// Holding the 0 down gives a +, as on a mobile phone.
    fn hold_for_plus(&mut self, ui: &egui::Ui, key: &egui::Response) {
        if !key.is_pointer_button_down_on() || self.plus_given {
            return;
        }
        let held = ui.input(|i| i.pointer.press_start_time().map_or(0.0, |start| i.time - start));
        if held >= PLUS_HOLD {
            self.plus_given = true;
            self.pad_entry = true;
            self.dial.push('+');
        } else {
            ui.ctx().request_repaint_after(Duration::from_millis(30));
        }
    }

    /// Whether a call rings.
    fn rings(&self) -> bool {
        self.state.call.as_ref().is_some_and(|call| call.phase == CallPhase::Incoming)
    }

    /// While a call rings a pet keeps the room it had before, and in a low window the keys give way
    /// for it: the dog must not shrink or vanish just when it is to bark.
    fn kept_room(&self) -> Option<f32> {
        (self.rings() && self.pet_room > 0.0).then_some(self.pet_room)
    }

    /// The area between the dial pad and the summary of the day, as wide as the pad, with the
    /// widget the user chose for it. It takes no room in the layout.
    fn below_pad(&mut self, ui: &egui::Ui, summary_height: f32) {
        let rest = ui.available_rect_before_wrap();
        let whole = egui::Rect::from_x_y_ranges(egui::Rangef::point(rest.center().x).expand(PAD_WIDTH / 2.0), rest.y_range());
        if !whole.is_positive() {
            return;
        }
        // The choice opens on the summary as well: in a low window there is little else.
        let clicks = widgets::sense(ui, whole, "below_pad");
        if let Some(widget) = widgets::choice(&clicks, self.widget_below_pad) {
            self.widget_below_pad = widget;
            self.persist();
        }
        let area = egui::Rect::from_min_max(whole.min + egui::vec2(0.0, WIDGET_GAP), whole.max - egui::vec2(0.0, summary_height));
        let stroked = clicks.interact_pointer_pos().filter(|_| clicks.clicked());
        let ringing = self.closing.is_none() && self.rings();
        let ground = area.with_min_y(self.kept_room().map_or(area.top(), |room| area.top().max(area.bottom() - room)));
        let seen = match self.widget_below_pad {
            Widget::History if area.height() >= WIDGET_ROW => {
                self.recent_calls(ui, area);
                if clicks.double_clicked() {
                    self.take_recent_number(area, clicks.interact_pointer_pos());
                }
                false
            }
            Widget::Cat => self.cat.show(ui, ground, stroked, ringing, self.software),
            Widget::Dog => self.dog.show(ui, ground, stroked, ringing, self.software),
            Widget::Empty | Widget::History => false,
        };
        if self.state.call.is_none() {
            self.pet_room = if seen { area.height() } else { 0.0 };
        }
    }

    /// Takes the number of the call at this place of the widget as the one to dial.
    fn take_recent_number(&mut self, area: egui::Rect, at: Option<egui::Pos2>) {
        let Some(at) = at.filter(|at| area.contains(*at)) else { return };
        let row = ((at.y - area.top()) / WIDGET_ROW) as usize;
        if let Some(entry) = self.history.iter().rev().nth(row) {
            self.dial = number_of(&entry.peer);
            // The number is complete, so there is nothing to offer for it.
            self.suggestions = Some((self.dial.clone(), Vec::new()));
        }
    }

    /// The latest calls, one line each, as many as the area holds. They fade out downwards.
    fn recent_calls(&self, ui: &egui::Ui, area: egui::Rect) {
        let palette = Palette::of(ui);
        let painter = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
        if self.history.is_empty() {
            painter.text(area.center_top(), egui::Align2::CENTER_TOP, tr!("Noch keine Anrufe.", "No calls yet."), egui::FontId::proportional(12.0), palette.muted);
            return;
        }
        let today = chrono::Local::now().date_naive();
        let rows = (area.height() / WIDGET_ROW).ceil() as usize;
        for (index, entry) in self.history.iter().rev().take(rows).enumerate() {
            let middle = area.top() + (index as f32 + 0.5) * WIDGET_ROW;
            let (icon, _, colour) = entry.kind(ui);
            painter.text(egui::pos2(area.left() + 10.0, middle), egui::Align2::CENTER_CENTER, icon.codepoint, egui::FontId::new(15.0, icon.font_family()), colour);
            let format = if entry.started.date_naive() == today { "%H:%M" } else { tr!("%d.%m.", "%d %b") };
            let time = painter.layout_no_wrap(entry.started.format(format).to_string(), egui::FontId::monospace(11.0), palette.soft);
            let left = area.right() - 4.0 - time.size().x;
            let text = egui::RichText::new(self.named(&entry.peer)).size(12.5);
            let name = egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Truncate), left - area.left() - 34.0, egui::TextStyle::Body);
            painter.galley(egui::pos2(left, middle - time.size().y / 2.0), time, palette.soft);
            painter.galley(egui::pos2(area.left() + 26.0, middle - name.size().y / 2.0), name, palette.strong);
        }
        widgets::fade_out(ui, area, palette.page);
    }

    /// A few words about today's calls for the bottom of the phone page.
    fn day_summary_lines(&self) -> [String; 2] {
        let stats = DayStats::of(&self.history, chrono::Local::now().date_naive());
        let count = |n: usize, de: (&str, &str), en: (&str, &str)| {
            let (one, many) = if lang::german() { de } else { en };
            format!("{n} {}", if n == 1 { one } else { many })
        };
        let minutes = count((stats.talked.as_secs() / 60) as usize, ("Minute", "Minuten"), ("minute", "minutes"));
        let people = count(stats.people, ("Person", "verschiedenen Personen"), ("person", "different people"));
        let missed = count(stats.missed, ("Anruf", "Anrufe"), ("call", "calls"));
        let unreached = count(stats.unreached, ("Mal", "Mal"), ("time", "times"));
        [
            trf!("Heute hast du {minutes} telefoniert, mit {people}.", "Today you were on the phone for {minutes}, with {people}."),
            trf!("{missed} hast du verpasst, und {unreached} wollte keiner mit dir telefonieren.", "You missed {missed}, and {unreached} nobody wanted to talk to you."),
        ]
    }

    /// The card for two calls at once: who the user talks to, and who waits.
    fn consultation_card(&mut self, ui: &mut egui::Ui, call: &CallSnapshot) {
        let palette = Palette::of(ui);
        let Some((current, waiting)) = self.lines.in_use_and_waiting() else { return };
        let time = |line: &cti::Line| line.connected.map(|c| format_duration(c.elapsed())).unwrap_or_default();
        let elapsed = time(current);
        let (state, colour) = match current.state {
            cti::State::Dialing => (tr!("Ruft an ...", "Calling ...").to_string(), palette.accent),
            cti::State::Failed => (tr!("Nicht erreichbar", "Cannot be reached").to_string(), palette.amber),
            cti::State::Active if current.held => (trf!("Gehalten  {elapsed}", "On hold  {elapsed}"), palette.amber),
            cti::State::Active => (trf!("Im Gespräch  {elapsed}", "In a call  {elapsed}"), palette.accent),
        };
        let (name, waits) = (self.named(&current.peer()), self.named(&waiting.peer()));
        let elapsed = time(waiting);
        let (swap, transfer, end) = (self.lines.swap(), self.lines.transfer(), self.lines.end_current());
        let free = !self.waits_for_server();
        let frame = egui::Frame::new().fill(palette.surface).stroke(egui::Stroke::new(1.0, palette.border)).corner_radius(theme::RADIUS).inner_margin(10);
        frame.show(ui, |ui| {
            let width = PAD_WIDTH - 22.0;
            ui.set_width(width);
            ui.vertical_centered(|ui| {
                ui.add(egui::Label::new(theme::bold(&name).size(16.0)).truncate());
                ui.add_space(3.0);
                ui.label(egui::RichText::new(state).monospace().size(12.0).color(colour));
                ui.add_space(3.0);
                ui.add(egui::Label::new(egui::RichText::new(trf!("Wartet: {waits}  {elapsed}", "Waiting: {waits}  {elapsed}")).size(12.0).color(palette.amber)).truncate());
                ui.add_space(9.0);
                ui.horizontal(|ui| {
                    let mut tile = |icon, text: &str, enabled, lit, fill| {
                        let size = egui::vec2((width - 2.0 * KEY_GAP) / 3.0, 52.0);
                        ui.add_enabled_ui(enabled, |ui| Tile { sign: Sign::Icon(icon), caption: text, name: text, lit, fill }.show(ui, size)).inner
                    };
                    if tile(ICON_SWAP_CALLS, tr!("Makeln", "Swap"), free && swap.is_some(), false, None).clicked() {
                        self.ask(swap);
                    }
                    let (icon, text) = if call.muted { (ICON_MIC, tr!("Ton an", "Unmute")) } else { (ICON_MIC_OFF, tr!("Stumm", "Mute")) };
                    if tile(icon, text, true, call.muted, None).clicked() {
                        self.send(Command::Mute(!call.muted));
                    }
                    // Without a way to end the one call only, it has to be clear that both end.
                    let (text, hint) = match &end {
                        Some(_) => (tr!("Auflegen", "Hang up"), trf!("Zurück zu {waits}", "Back to {waits}")),
                        None => (tr!("Beide beenden", "End both"), tr!("Beendet beide Anrufe", "Ends both calls").to_string()),
                    };
                    if tile(ICON_CALL_END, text, free || end.is_none(), false, Some(theme::REJECT)).on_hover_text(hint).clicked() {
                        self.hang_up();
                    }
                });
                ui.add_space(KEY_GAP);
                self.level_bars.show(ui, call.levels.as_deref(), call.muted, width);
                ui.add_space(KEY_GAP);
                let button = egui::Button::new(tr!("Beide verbinden", "Connect them")).min_size(egui::vec2(width, 28.0));
                if ui.add_enabled(free && transfer.is_some(), button).on_hover_text(trf!("Verbindet {waits} mit {name}", "Connects {waits} with {name}")).clicked() {
                    self.handing_over = true;
                    self.ask(transfer);
                }
            });
        });
    }

    /// What can be done with the number in the field during a call.
    fn hand_over_buttons(&mut self, ui: &mut egui::Ui, active: bool, width: f32) {
        let target = self.dial.trim().to_string();
        if !self.acd || target.is_empty() {
            let label = match (target.is_empty(), self.acd) {
                (true, true) => tr!("Rückfrage, Vermitteln: Nummer eingeben", "Consult, transfer: enter the number").to_string(),
                (true, false) => tr!("Vermitteln: Nummer eingeben", "Transfer: enter the number").to_string(),
                _ => trf!("Vermitteln an {target}", "Transfer to {target}"),
            };
            if ui.add_enabled(!target.is_empty(), egui::Button::new(label).truncate().min_size(egui::vec2(width, 28.0))).clicked() {
                self.transfer(target);
                self.dial.clear();
            }
            return;
        }
        ui.horizontal(|ui| {
            let size = egui::vec2((width - KEY_GAP) / 2.0, 28.0);
            let can = active && self.lines.can_consult() && self.call_requests.is_some() && !self.waits_for_server();
            let why = if active { tr!("Die Telefonanlage lässt das gerade nicht zu", "The PBX does not allow it now") } else { tr!("Erst den Anruf fortsetzen", "Resume the call first") };
            let consult = ui.add_enabled(can, egui::Button::new(tr!("Rückfrage", "Consult")).min_size(size));
            let consult = consult.on_hover_text(trf!("Ruft {target} an, der Anruf wartet so lange", "Calls {target} while the call waits")).on_disabled_hover_text(why);
            let transfer = ui.add(egui::Button::new(tr!("Vermitteln", "Transfer")).min_size(size));
            let transfer = transfer.on_hover_text(trf!("Gibt den Anruf ohne Rückfrage an {target}", "Hands the call to {target} without asking"));
            if consult.clicked() {
                self.handing_over = false;
                let request = self.lines.consult(&ua::dialable(&target));
                self.ask(request);
                self.dial.clear();
            } else if transfer.clicked() {
                self.transfer(target);
                self.dial.clear();
            }
        });
    }

    fn call_card(&mut self, ui: &mut egui::Ui, call: &CallSnapshot) {
        if self.lines.consultation().is_some() {
            return self.consultation_card(ui, call);
        }
        // When the one consulted hangs up, the telephone system may leave the first on hold.
        let retrieve = self.lines.retrieve().filter(|_| call.phase == CallPhase::Active);
        let phase = if retrieve.is_some() { CallPhase::Held } else { call.phase };
        let palette = Palette::of(ui);
        let frame = egui::Frame::new().fill(palette.surface).stroke(egui::Stroke::new(1.0, palette.border)).corner_radius(theme::RADIUS).inner_margin(10);
        frame.show(ui, |ui| {
            let width = PAD_WIDTH - 22.0;
            ui.set_width(width);
            ui.vertical_centered(|ui| {
                ui.label(theme::bold(self.named(&call.peer)).size(16.0));
                ui.add_space(3.0);
                let elapsed = self.shown().and_then(|t| t.connected).map(|c| format_duration(c.elapsed())).unwrap_or_default();
                let (text, colour) = match phase {
                    CallPhase::Incoming => (tr!("Eingehender Anruf", "Incoming call").to_string(), palette.accent),
                    CallPhase::Dialing => (tr!("Ruft an ...", "Calling ...").to_string(), palette.accent),
                    CallPhase::Active => (trf!("Im Gespräch  {elapsed}", "In a call  {elapsed}"), palette.accent),
                    CallPhase::Held => (trf!("Gehalten  {elapsed}", "On hold  {elapsed}"), palette.amber),
                };
                ui.label(egui::RichText::new(text).monospace().size(12.0).color(colour));
                if let Some(queue) = &call.queue {
                    ui.add(egui::Label::new(egui::RichText::new(trf!("über {queue}", "through {queue}")).weak().small()).truncate());
                }
                if let Some(codec) = &call.codec {
                    ui.label(egui::RichText::new(codec.to_string()).weak().small());
                }
                ui.add_space(9.0);
                ui.horizontal(|ui| {
                    let mut tile = |icon, text: &str, lit, fill, count: f32| {
                        let size = egui::vec2((width - (count - 1.0) * KEY_GAP) / count, 52.0);
                        Tile { sign: Sign::Icon(icon), caption: text, name: text, lit, fill }.show(ui, size).clicked()
                    };
                    match phase {
                        CallPhase::Incoming => {
                            if tile(ICON_CALL, tr!("Annehmen", "Answer"), false, Some(theme::CONFIRM), 2.0) {
                                self.send(Command::Answer);
                            }
                            if tile(ICON_CALL_END, tr!("Ablehnen", "Decline"), false, Some(theme::REJECT), 2.0) {
                                self.send(Command::Hangup);
                            }
                        }
                        CallPhase::Dialing => {
                            let (icon, text) = if call.muted { (ICON_MIC, tr!("Ton an", "Unmute")) } else { (ICON_MIC_OFF, tr!("Stumm", "Mute")) };
                            if tile(icon, text, call.muted, None, 2.0) {
                                self.send(Command::Mute(!call.muted));
                            }
                            if tile(ICON_CALL_END, tr!("Abbrechen", "Cancel"), false, Some(theme::REJECT), 2.0) {
                                self.send(Command::Hangup);
                            }
                        }
                        CallPhase::Active | CallPhase::Held => {
                            let held = phase == CallPhase::Held;
                            let (icon, text) = if held { (ICON_PLAY_ARROW, tr!("Fortsetzen", "Resume")) } else { (ICON_PAUSE, tr!("Halten", "Hold")) };
                            if tile(icon, text, held, None, 3.0) {
                                match &retrieve {
                                    Some(_) => self.ask(retrieve.clone()),
                                    None => self.send(if held { Command::Resume } else { Command::Hold }),
                                }
                            }
                            let (icon, text) = if call.muted { (ICON_MIC, tr!("Ton an", "Unmute")) } else { (ICON_MIC_OFF, tr!("Stumm", "Mute")) };
                            if tile(icon, text, call.muted, None, 3.0) {
                                self.send(Command::Mute(!call.muted));
                            }
                            if tile(ICON_CALL_END, tr!("Auflegen", "Hang up"), false, Some(theme::REJECT), 3.0) {
                                self.send(Command::Hangup);
                            }
                        }
                    }
                });
                if matches!(call.phase, CallPhase::Active | CallPhase::Held) {
                    ui.add_space(KEY_GAP);
                    self.level_bars.show(ui, call.levels.as_deref(), call.muted, width);
                    ui.add_space(KEY_GAP);
                    self.hand_over_buttons(ui, phase == CallPhase::Active, width);
                }
            });
        });
    }

    fn contacts_page(&mut self, ui: &mut egui::Ui) {
        if self.contact_form.is_some() {
            self.contact_form_page(ui);
            return;
        }
        ui.horizontal(|ui| {
            // As high as the three buttons beside it.
            let button = egui::vec2(36.0, 28.0);
            let width = ui.available_width() - 3.0 * (button.x + ui.spacing().item_spacing.x);
            let search = egui::TextEdit::singleline(&mut self.contact_search).hint_text(tr!("Name, Nummer, Abteilung ...", "Name, number, department ..."));
            ui.add(search.desired_width(width).min_size(egui::vec2(width, button.y)).align(egui::Align2::LEFT_CENTER));
            // The user's own contacts have no status.
            let company = self.contact_tab == ContactTab::Company;
            // A search goes through everybody, and the filter is back when it is over.
            let filterable = company && self.contact_search.trim().is_empty();
            let filter = ui
                .add_enabled(filterable, egui::Button::selectable(self.only_available && filterable, icon_text(ICON_FILTER_ALT).size(18.0)).frame_when_inactive(true).min_size(button))
                .on_hover_text(if self.only_available { tr!("Alle Kontakte anzeigen", "Show all contacts") } else { tr!("Nur verfügbare Kontakte anzeigen", "Show available contacts only") })
                .on_disabled_hover_text(if company { tr!("Die Suche zeigt alle Kontakte, auch nicht verfügbare", "The search shows all contacts, also those not available") } else { tr!("Nur für Kontakte der Firma", "For company contacts only") });
            if filter.clicked() {
                self.only_available = !self.only_available;
                self.available_scan = Default::default();
            }
            let refresh = ui.add_enabled(!self.directory_loading, egui::Button::new(icon_text(ICON_REFRESH).size(18.0)).min_size(button)).on_hover_text(tr!("Verzeichnis neu abgleichen", "Synchronise the directory again"));
            if refresh.clicked() {
                if let Some(tx) = &self.refresh_directory {
                    self.directory_loading = tx.try_send(()).is_ok();
                }
            }
            if ui.add(egui::Button::new(icon_text(ICON_ADD).size(18.0)).min_size(button)).on_hover_text(tr!("Hinzufügen", "Add")).clicked() {
                self.contact_form = Some(ContactForm::default());
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.contact_tab, ContactTab::Company, tr!("Firma", "Company"));
            ui.selectable_value(&mut self.contact_tab, ContactTab::Own, tr!("Eigene", "Own"));
            // The groups of the server divide the corporate directory only.
            if self.contact_tab == ContactTab::Company && !self.groups.is_empty() {
                ui.separator();
                if ui.add(egui::Button::selectable(self.contact_group.is_none(), tr!("Alle", "All"))).clicked() {
                    self.contact_group = None;
                }
                for (index, group) in self.groups.iter().enumerate() {
                    if ui.add(egui::Button::selectable(self.contact_group == Some(index), &group.name)).clicked() {
                        self.contact_group = Some(index);
                    }
                }
            }
        });
        ui.separator();

        let own = self.contact_tab == ContactTab::Own;
        let needle = self.contact_search.trim().to_lowercase();
        let list = if own { &self.own_contacts } else { &self.contacts };
        let members = self.contact_group.and_then(|i| self.groups.get(i)).map(|g| &g.members).filter(|_| !own);
        let mut matching: Vec<usize> = list
            .iter()
            .enumerate()
            .filter(|(_, c)| members.is_none_or(|m| m.contains(&c.id)) && contact_matches(c, &needle))
            .map(|(index, _)| index)
            .collect();
        // The phone book is not listed: only a search in all company contacts brings up its
        // entries, after those of the directory.
        // They have no status either, so the filter for it does not apply to a search.
        let only_available = self.only_available && !own && needle.is_empty();
        let searched = !own && members.is_none() && !needle.is_empty();
        let extra: Vec<usize> = self.phone_book.iter().enumerate().filter(|(_, c)| searched && contact_matches(c, &needle)).map(|(index, _)| index).collect();
        // Only the presence of the contacts at the top of the list is asked for, or that of
        // all of them to find those who are available.
        let mut progress = None;
        let wanted = if only_available {
            let available = |id: &str| self.contact_presence.get(&id.to_lowercase()).is_some_and(|p| p.indicator() == Indicator::Available);
            let now = ui.input(|i| i.time);
            let all = matching.iter().filter_map(|i| list[*i].presence_id.clone()).collect();
            let wanted = self.available_scan.watch(all, now, available).to_vec();
            if let Some(rest) = self.available_scan.remaining(now) {
                ui.ctx().request_repaint_after(Duration::from_secs_f64(rest.max(0.0)));
            }
            progress = self.available_scan.progress();
            matching.retain(|i| list[*i].presence_id.as_deref().is_some_and(available));
            Some(wanted)
        } else {
            // Others are watched now, so the filter has to start over afterwards.
            self.available_scan = Default::default();
            (!matching.is_empty()).then(|| matching.iter().take(PRESENCE_WATCHED).filter_map(|i| list[*i].presence_id.clone()).collect())
        };
        // With many contacts it takes a few rounds, see `available::Scan`.
        if let Some((checked, all)) = progress.filter(|(_, all)| *all > wsp::MAX_WATCHED) {
            ui.label(egui::RichText::new(trf!("Status wird abgefragt ... {checked} von {all}", "Asking for the status ... {checked} of {all}")).weak().small());
        }
        let nobody = list.is_empty();
        if let Some(wanted) = wanted {
            self.watch(wanted);
        }
        if matching.is_empty() && extra.is_empty() {
            ui.add_space(8.0);
            ui.label(match (nobody, own, self.directory_loading) {
                (true, true, _) => tr!("Noch keine eigenen Kontakte. Mit dem Plus oben legst du einen an.", "No contacts of your own yet. The plus above creates one."),
                (true, false, true) => tr!("Verzeichnis wird geladen ...", "Loading the directory ..."),
                (true, false, false) => tr!("Das Verzeichnis ist leer.", "The directory is empty."),
                (false, ..) if only_available && progress.is_some() => tr!("Status wird abgefragt ...", "Asking for the status ..."),
                (false, ..) if only_available => tr!("Keine verfügbaren Kontakte.", "Nobody is available."),
                (false, ..) => tr!("Keine Treffer.", "No matches."),
            });
            return;
        }
        let teams = self.teams_manages_status();
        let list = if own { &self.own_contacts } else { &self.contacts };
        let mut dial = None;
        let mut edit = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let found = matching.iter().map(|index| &list[*index]).chain(extra.iter().map(|index| &self.phone_book[*index]));
            for contact in found.take(CONTACTS_SHOWN) {
                let presence = contact.presence_id.as_ref().and_then(|id| self.contact_presence.get(&id.to_lowercase()));
                ui.horizontal(|ui| {
                    let name = if self.last_name_first { contact.name_last_first() } else { contact.name() };
                    // Only for rows in sight, so that not the pictures of everybody are loaded.
                    let row = egui::Rect::from_min_size(ui.cursor().min, egui::Vec2::splat(30.0));
                    let photo = if ui.is_rect_visible(row) { self.pictures.of(contact) } else { None };
                    let avatar = avatar_widget(ui, 30.0, photo.as_ref(), &initials(&contact.name()), presence.map(|p| Mark::of(p.indicator())), self.status_signs);
                    if contact.id.starts_with(carddav::ID_PREFIX) {
                        external_badge(ui, avatar.rect);
                        avatar.on_hover_text(tr!("Aus einem externen Adressbuch", "From an external address book"));
                    }
                    ui.vertical(|ui| {
                        // The call button comes after the texts.
                        let width = ui.available_width() - 48.0;
                        ui.label(theme::bold(if name.is_empty() { tr!("(ohne Namen)", "(no name)") } else { &name }));
                        let details: Vec<&str> = [contact.department.as_str(), contact.company.as_str()].into_iter().filter(|d| !d.is_empty()).collect();
                        let status = presence.map(|p| p.status_name.as_str()).filter(|s| !s.is_empty()).map(|s| if teams { micollab::teams_status_name(s) } else { s });
                        let line = details.into_iter().chain(status).collect::<Vec<_>>().join(" · ");
                        if !line.is_empty() {
                            ui.label(egui::RichText::new(line).color(ui.visuals().text_color()).small());
                        }
                        if let Some(text) = presence.and_then(|p| p.message.as_deref()).filter(|text| !text.is_empty()) {
                            message::of_contact(ui, text, width);
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // One call button; a click opens the choice of the contact's numbers.
                        let button = ui
                            .add_enabled(!contact.phones.is_empty(), egui::Button::new(icon_text(ICON_CALL).size(18.0)))
                            .on_hover_text(tr!("Anrufen", "Call"))
                            .on_disabled_hover_text(tr!("Keine Nummer hinterlegt", "No number stored"));
                        let mut menu = egui::Popup::menu(&button);
                        if self.demo_number_menu && contact.phones.len() > 1 {
                            menu = menu.open(true);
                        }
                        menu.show(|ui| {
                            ui.set_min_width(190.0);
                            for phone in &contact.phones {
                                // Number on the left, its kind (Work, Mobile, ...) on the right.
                                if ui.add(egui::Button::new(&phone.number).shortcut_text(phone_label(&phone.label))).clicked() {
                                    dial = Some(phone.number.clone());
                                    ui.close();
                                }
                            }
                        });
                        if own && ui.button(icon_text(ICON_EDIT).size(18.0)).on_hover_text(tr!("Bearbeiten", "Edit")).clicked() {
                            edit = Some(ContactForm::edit(contact));
                        }
                    });
                });
                ui.separator();
            }
            if matching.len() + extra.len() > CONTACTS_SHOWN {
                ui.label(egui::RichText::new(trf!("{} weitere Kontakte – Suche verfeinern.", "{} more contacts – refine the search.", matching.len() + extra.len() - CONTACTS_SHOWN)).weak());
            }
        });
        if edit.is_some() {
            self.contact_form = edit;
        }
        if let Some(number) = dial {
            self.dial = number;
            self.page = Page::Phone;
            self.place_call();
        }
    }

    /// The form for one of the user's own contacts, shown in place of the list.
    fn contact_form_page(&mut self, ui: &mut egui::Ui) {
        let Some(form) = &mut self.contact_form else { return };
        let (mut save, mut cancel, mut delete) = (false, false, false);
        ui.heading(if form.id.is_empty() { tr!("Neuer Kontakt", "New contact") } else { tr!("Kontakt bearbeiten", "Edit contact") });
        ui.add_space(8.0);
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let complete = form.complete();
            let [work, mobile, home] = &mut form.numbers;
            let fields = [
                (tr!("Vorname", "First name"), &mut form.first_name),
                (tr!("Nachname", "Last name"), &mut form.last_name),
                (tr!("Firma", "Company"), &mut form.company),
                (tr!("Abteilung", "Department"), &mut form.department),
                (tr!("E-Mail", "Email"), &mut form.email),
                (tr!("Telefon geschäftlich", "Business phone"), work),
                (tr!("Telefon mobil", "Mobile phone"), mobile),
                (tr!("Telefon privat", "Home phone"), home),
            ];
            egui::Grid::new("contact_form").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                for (label, value) in fields {
                    ui.label(label);
                    ui.add(egui::TextEdit::singleline(value).desired_width(240.0));
                    ui.end_row();
                }
            });
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                save = ui.add_enabled(complete, egui::Button::new(tr!("Speichern", "Save"))).on_disabled_hover_text(tr!("Vor- oder Nachname fehlt", "First or last name is missing")).clicked();
                cancel = ui.button(tr!("Abbrechen", "Cancel")).clicked();
                if !form.id.is_empty() {
                    ui.add_space(16.0);
                    // Deleting takes a second click on the same button.
                    if ui.button(if form.confirm_delete { tr!("Wirklich löschen?", "Really delete?") } else { tr!("Löschen", "Delete") }).clicked() {
                        delete = form.confirm_delete;
                        form.confirm_delete = true;
                    }
                }
            });
        });
        if save {
            self.save_contact_form();
        } else if delete {
            self.delete_contact_form();
        } else if cancel {
            self.contact_form = None;
        }
    }

    fn history_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(tr!("Verlauf", "History"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(!self.history.is_empty(), egui::Button::new(tr!("Verlauf löschen", "Clear history"))).clicked() {
                    self.history.clear();
                    if let Some(Err(e)) = self.store.as_ref().map(Store::clear_calls) {
                        self.status_line = trf!("Verlauf konnte nicht gelöscht werden: {e:#}", "The history could not be cleared: {e:#}");
                    }
                }
            });
        });
        ui.add_space(8.0);
        if self.history.is_empty() {
            ui.label(tr!("Noch keine Anrufe.", "No calls yet."));
            return;
        }
        let mut redial = None;
        let mut save = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for entry in self.history.iter().rev() {
                ui.horizontal(|ui| {
                    let (icon, kind, colour) = entry.kind(ui);
                    ui.label(icon_text(icon).size(20.0).color(colour)).on_hover_text(kind);
                    ui.vertical(|ui| {
                        ui.label(theme::bold(self.named(&entry.peer)));
                        let duration = entry.duration.map(|d| format!("  {}", format_duration(d))).unwrap_or_default();
                        ui.label(egui::RichText::new(format!("{kind}  {}{duration}", entry.started.format(tr!("%d.%m. %H:%M", "%d %b %H:%M")))).color(colour).small());
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(icon_text(ICON_CALL).size(18.0)).on_hover_text(tr!("Anrufen", "Call")).clicked() {
                            redial = Some(number_of(&entry.peer));
                        }
                        // A number that came without a name and that no contact has can be saved.
                        let nameless = !entry.peer.contains('(') && self.unknown_number(&entry.peer);
                        if nameless && ui.button(icon_text(ICON_PERSON_ADD).size(18.0)).on_hover_text(tr!("Als Kontakt speichern", "Save as contact")).clicked() {
                            save = Some(entry.peer.clone());
                        }
                    });
                });
                ui.separator();
            }
        });
        if let Some(number) = redial {
            self.dial = number;
            self.page = Page::Phone;
            self.place_call();
        }
        if let Some(number) = save {
            self.contact_form = Some(ContactForm::for_number(&number));
            self.page = Page::Contacts;
        }
    }

    fn connecting_text(teleworker: bool) -> &'static str {
        if teleworker {
            tr!("Verbinde als Teleworker mit dem Telefonserver ...", "Connecting to the phone server as teleworker ...")
        } else {
            tr!("Verbinde direkt mit der Telefonanlage ...", "Connecting directly to the PBX ...")
        }
    }

    /// Signs the softphone off and registers it with the other SIP account of the profile.
    fn set_teleworker(&mut self, teleworker: bool) {
        self.teleworker = teleworker;
        self.login.teleworker = Some(teleworker);
        self.persist();
        self.switch_account.store(true, Ordering::SeqCst);
        self.send(Command::Quit);
        self.status_line = tr!("Wechsle das Telefonkonto ...", "Switching the phone account ...").into();
    }
}

/// Up to two initials of a name: first and last word, e.g. "Erika von Muster" -> "EM".
/// A login name like "e.muster@example.org" gives "EM" as well.
fn initials(name: &str) -> String {
    let name = name.split('@').next().unwrap_or(name);
    let words: Vec<&str> = name.split(|c: char| c.is_whitespace() || c == '.' || c == ',' || c == '_' || c == '-').filter(|w| !w.is_empty()).collect();
    let first = words.first().and_then(|w| w.chars().next());
    let last = if words.len() > 1 { words.last().and_then(|w| w.chars().next()) } else { None };
    let text: String = first.into_iter().chain(last).flat_map(char::to_uppercase).collect();
    if text.is_empty() {
        "?".to_string()
    } else {
        text
    }
}

/// Height of the title bar the windows draw themselves.
const TITLE_BAR_HEIGHT: f32 = 36.0;

/// The title bar of a window, in place of the one the system would draw: icon and title,
/// and the buttons to minimise, maximise and close. Dragging it moves the window, a double
/// click maximises it. It has to be the first panel of the window.
fn title_bar(ui: &mut egui::Ui, title: &str) {
    // In the colour of sidebar and header, so the bar is part of them and not a frame around them.
    let frame = egui::Frame::new().fill(Palette::of(ui).chrome);
    egui::Panel::top("title_bar").show_separator_line(false).exact_size(TITLE_BAR_HEIGHT).resizable(false).frame(frame).show(ui, |ui| {
        let ctx = ui.ctx().clone();
        let rect = ui.max_rect();
        let (maximized, focused) = ui.input(|input| (input.viewport().maximized.unwrap_or(false), input.viewport().focused.unwrap_or(true)));

        // Added first, so the buttons that follow lie on top of it.
        let bar = ui.interact(rect, ui.scope_id().with("drag"), egui::Sense::click_and_drag());
        if bar.double_clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        } else if bar.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }

        // One pixel of the picture on one of the screen, or its thin frame gets lost in places.
        use egui::emath::GuiRounding as _;
        let scale = ctx.pixels_per_point();
        let picture = title_icon(&ctx, (18.0 * scale).round() as usize);
        let size = picture.size_vec2() / scale;
        let corner = (egui::pos2(rect.left() + 20.0, rect.center().y) - size / 2.0).round_to_pixels(scale);
        let icon = egui::Rect::from_min_size(corner, size);
        ui.painter().image(picture.id(), icon, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
        // A window in the background has a paler title, as the system's title bars do. A new dialog
        // is not in front yet: it gets there by being shown after its second picture, see `is_drawn`.
        let new = ctx.viewport_id() != egui::ViewportId::ROOT && ctx.cumulative_frame_nr() < 2;
        let colour = if focused || new { ui.visuals().text_color() } else { ui.visuals().weak_text_color() };
        let buttons = 3.0 * TITLE_BUTTON_WIDTH;
        let text = ui.painter().layout_no_wrap(title.to_owned(), egui::FontId::proportional(13.0), colour);
        let clip = egui::Rect::from_min_max(egui::pos2(icon.right() + 8.0, rect.top()), egui::pos2(rect.right() - buttons - 8.0, rect.bottom()));
        ui.painter().with_clip_rect(clip).galley(egui::pos2(clip.left(), rect.center().y - text.size().y / 2.0), text, colour);

        let button = |index: f32| egui::Rect::from_min_max(egui::pos2(rect.right() - (index + 1.0) * TITLE_BUTTON_WIDTH, rect.top()), egui::pos2(rect.right() - index * TITLE_BUTTON_WIDTH, rect.bottom()));
        if title_button(ui, button(0.0), TitleButton::Close, tr!("Schließen", "Close")).clicked() {
            // Asks the window to close like the system's button does, see `handle_close`.
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let (icon, label) = if maximized { (TitleButton::Restore, tr!("Verkleinern", "Restore")) } else { (TitleButton::Maximise, tr!("Maximieren", "Maximise")) };
        if title_button(ui, button(1.0), icon, label).clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }
        if title_button(ui, button(2.0), TitleButton::Minimise, tr!("Minimieren", "Minimise")).clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
    });
}

/// Width of a button in the title bar.
const TITLE_BUTTON_WIDTH: f32 = 44.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TitleButton {
    Minimise,
    Maximise,
    Restore,
    Close,
}

/// One button of the title bar: flat, as high as the bar, and filled only under the
/// pointer; the one that closes the window turns red there. The signs are drawn as thin
/// lines, which stay sharper at this size than the glyphs of the icon font.
fn title_button(ui: &mut egui::Ui, rect: egui::Rect, kind: TitleButton, label: &str) -> egui::Response {
    let response = ui.interact(rect, ui.scope_id().with(kind), egui::Sense::click());
    let (hovered, pressed) = (response.hovered(), response.is_pointer_button_down_on());
    let closes = kind == TitleButton::Close;
    let fill = match (hovered, pressed, closes) {
        (_, true, true) => theme::REJECT.gamma_multiply(0.8),
        (true, _, true) => theme::REJECT,
        (_, true, false) => ui.visuals().widgets.active.weak_bg_fill,
        (true, _, false) => ui.visuals().widgets.hovered.weak_bg_fill,
        _ => egui::Color32::TRANSPARENT,
    };
    let colour = if closes && (hovered || pressed) { egui::Color32::WHITE } else { ui.visuals().text_color() };
    let painter = ui.painter();
    painter.rect_filled(rect, 0, fill);
    let stroke = egui::Stroke::new(1.0, colour);
    // On whole pixels, or the thin lines blur.
    let centre = egui::pos2(painter.round_to_pixel_center(rect.center().x), painter.round_to_pixel_center(rect.center().y));
    let half = 5.0;
    let square = |offset: egui::Vec2, half: f32| egui::Rect::from_center_size(centre + offset, egui::Vec2::splat(2.0 * half));
    match kind {
        TitleButton::Minimise => {
            painter.line_segment([centre - egui::vec2(half, 0.0), centre + egui::vec2(half, 0.0)], stroke);
        }
        TitleButton::Maximise => {
            painter.rect_stroke(square(egui::Vec2::ZERO, half), 0, stroke, egui::StrokeKind::Middle);
        }
        TitleButton::Restore => {
            // Two windows, one behind the other; the one in front hides part of the other.
            let (front, back) = (square(egui::vec2(-1.0, 1.0), half - 1.0), square(egui::vec2(1.0, -1.0), half - 1.0));
            painter.line_segment([back.left_top(), back.right_top()], stroke);
            painter.line_segment([back.right_top(), back.right_bottom()], stroke);
            painter.line_segment([back.left_top(), egui::pos2(back.left(), front.top())], stroke);
            painter.line_segment([back.right_bottom(), egui::pos2(front.right(), back.bottom())], stroke);
            painter.rect_stroke(front, 0, stroke, egui::StrokeKind::Middle);
        }
        TitleButton::Close => {
            painter.line_segment([centre - egui::Vec2::splat(half), centre + egui::Vec2::splat(half)], stroke);
            painter.line_segment([centre + egui::vec2(-half, half), centre + egui::vec2(half, -half)], stroke);
        }
    }
    response.on_hover_text(label)
}

/// The program's icon as a picture for the title bar, about `width` pixels wide. Loaded once
/// for each width, as the windows may be on screens with different scaling.
fn title_icon(ctx: &egui::Context, width: usize) -> egui::TextureHandle {
    let id = egui::Id::unique(("title_icon", width));
    if let Some(texture) = ctx.data(|data| data.get_temp::<egui::TextureHandle>(id)) {
        return texture;
    }
    let image = bitmap_in_ico(ICO, width).unwrap_or_default();
    let texture = ctx.load_texture("title_icon", image, egui::TextureOptions::NEAREST);
    ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
    texture
}

/// Whether a window beside the main one has been drawn already. Until then it stays hidden: Windows
/// would show it white for as long as its first picture takes, and without a graphics card that is
/// long enough to be seen.
fn is_drawn(ctx: &egui::Context, window: egui::ViewportId) -> bool {
    let drawn = !cfg!(windows) || ctx.input(|input| input.raw.viewports.contains_key(&window));
    if !drawn {
        ctx.request_repaint(); // the next picture shows it
    }
    drawn
}

/// What the frame of the system would do at the edges of a window: a thin line around it,
/// and edges and corners that resize it when dragged. A maximised window has neither.
fn window_edges(ctx: &egui::Context) {
    use egui::{CursorIcon, ResizeDirection};
    if ctx.input(|input| input.viewport().maximized.unwrap_or(false) || input.viewport().fullscreen.unwrap_or(false)) {
        return;
    }
    let window = ctx.content_rect();
    let viewport = ctx.viewport_id();
    // Windows rounds the corners and draws the line itself; elsewhere the line is drawn here.
    #[cfg(windows)]
    finish_windows();
    #[cfg(not(windows))]
    {
        let line = ctx.global_style().visuals.window_stroke.color;
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique(("window_outline", viewport)));
        ctx.layer_painter(layer).rect_stroke(window, 0, egui::Stroke::new(1.0, line), egui::StrokeKind::Inside);
    }

    // The corners reach further along the edges than the edges are deep, so they are easy to hit.
    const EDGE: f32 = 4.0;
    const CORNER: f32 = 12.0;
    let xs = [window.left(), window.left() + CORNER, window.right() - CORNER, window.right()];
    let ys = [window.top(), window.top() + CORNER, window.bottom() - CORNER, window.bottom()];
    let (left, right) = (window.left() + EDGE, window.right() - EDGE);
    let (top, bottom) = (window.top() + EDGE, window.bottom() - EDGE);
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1));
    let zones = [
        (ResizeDirection::North, CursorIcon::ResizeNorth, rect(xs[1], ys[0], xs[2], top)),
        (ResizeDirection::South, CursorIcon::ResizeSouth, rect(xs[1], bottom, xs[2], ys[3])),
        (ResizeDirection::West, CursorIcon::ResizeWest, rect(xs[0], ys[1], left, ys[2])),
        (ResizeDirection::East, CursorIcon::ResizeEast, rect(right, ys[1], xs[3], ys[2])),
        (ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest, rect(xs[0], ys[0], xs[1], top)),
        (ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest, rect(xs[0], ys[0], left, ys[1])),
        (ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast, rect(xs[2], ys[0], xs[3], top)),
        (ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast, rect(right, ys[0], xs[3], ys[1])),
        (ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest, rect(xs[0], bottom, xs[1], ys[3])),
        (ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest, rect(xs[0], ys[2], left, ys[3])),
        (ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast, rect(xs[2], bottom, xs[3], ys[3])),
        (ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast, rect(right, ys[2], xs[3], ys[3])),
    ];
    for (index, (direction, cursor, zone)) in zones.into_iter().enumerate() {
        // Areas of their own above everything else, so a press on an edge does not also
        // reach a button that lies under it.
        let area = egui::Area::new(egui::Id::unique(("window_edge", viewport, index))).order(egui::Order::Foreground).fixed_pos(zone.min).sense(egui::Sense::hover());
        let response = area.show(ctx, |ui| ui.allocate_response(zone.size(), egui::Sense::drag())).inner;
        if response.hovered() || response.dragged() {
            ctx.set_cursor_icon(cursor);
        }
        if response.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
        }
    }
}

/// Gives the program's windows what Windows gives by itself only to those with a frame of the
/// system: round corners, a thin line around them and a shadow. Versions before Windows 11 do not
/// know the first two and leave the corners square. It also puts their contents right, see
/// `show_sharply`.
#[cfg(windows)]
fn finish_windows() {
    use std::ffi::c_void;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumThreadWindows(thread: u32, callback: unsafe extern "system" fn(*mut c_void, isize) -> i32, parameter: isize) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(window: *mut c_void, attribute: u32, value: *const c_void, size: u32) -> i32;
    }
    unsafe extern "system" fn finish(window: *mut c_void, _parameter: isize) -> i32 {
        const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
        let round: u32 = 2; // DWMWCP_ROUND
        // SAFETY: the value is a u32 that lives through the call, and its size is given.
        unsafe { DwmSetWindowAttribute(window, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const round).cast(), size_of::<u32>() as u32) };
        show_sharply(window);
        1 // go on with the next window
    }
    // All windows are made by the thread that draws them, which is this one. Asking again
    // for a window that is finished already changes nothing, so no list of them is kept.
    // SAFETY: the callback matches what the function expects and uses nothing but its arguments.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), finish, 0) };
}

/// Lets a window be shown just as it is drawn. To give a window without a frame of the system its
/// shadow, winit moves the contents down by one row of pixels. The last row is then outside of the
/// window, and Windows squeezes the whole picture by one row, which blurs it, most of all halfway
/// down. So the contents are put back whenever Windows asks where they go. For the shadow, Windows
/// is told instead that its frame reaches one row into the window, where the contents cover it.
/// winit has a switch against the move, but eframe hands out only the main window, and one way for
/// all windows is enough.
///
/// Contents that are just as large as the window have a drawback while the user drags one of its
/// edges: Windows shows every new size before it is drawn, and until then stretches the last
/// picture (DirectX) or shows it further behind the edge (Vulkan), as if all hung on a rubber
/// band. If the two differ in size, it keeps them closer together. So the last row is left out for
/// as long as an edge is dragged; in Windows 11 the line around the window covers it. It is not
/// left out for good, as winit takes both sizes for the same: the window would lose a row with
/// each start and on each way to a screen of another scale.
#[cfg(windows)]
fn show_sharply(window: *mut std::ffi::c_void) {
    use std::ffi::c_void;
    use std::ptr::null_mut;
    /// Left, top, right and bottom, as in RECT.
    type Rect = [i32; 4];
    type Procedure = unsafe extern "system" fn(*mut c_void, u32, usize, isize, usize, usize) -> isize;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowRect(window: *mut c_void, rect: *mut Rect) -> i32;
        fn ClientToScreen(window: *mut c_void, point: *mut [i32; 2]) -> i32;
        fn SetWindowPos(window: *mut c_void, after: *mut c_void, x: i32, y: i32, width: i32, height: i32, flags: u32) -> i32;
    }
    #[link(name = "comctl32")]
    unsafe extern "system" {
        fn SetWindowSubclass(window: *mut c_void, procedure: Procedure, id: usize, data: usize) -> i32;
        fn RemoveWindowSubclass(window: *mut c_void, procedure: Procedure, id: usize) -> i32;
        fn DefSubclassProc(window: *mut c_void, message: u32, wparam: usize, lparam: isize) -> isize;
    }
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmExtendFrameIntoClientArea(window: *mut c_void, margins: *const [i32; 4]) -> i32;
    }

    /// Lets Windows ask again where the contents of the window go.
    unsafe fn ask_again(window: *mut c_void) {
        const KEEP_SIZE_PLACE_ORDER_FOCUS: u32 = 0x0001 | 0x0002 | 0x0004 | 0x0010;
        const SWP_FRAMECHANGED: u32 = 0x0020;
        // SAFETY: the caller has a window of this thread.
        unsafe { SetWindowPos(window, null_mut(), 0, 0, 0, 0, KEEP_SIZE_PLACE_ORDER_FOCUS | SWP_FRAMECHANGED) };
    }

    /// Gets the messages of the window before winit does. `left_out` is how many rows the contents
    /// lack at the bottom: 1 while an edge is dragged, else 0.
    unsafe extern "system" fn put_back(window: *mut c_void, message: u32, wparam: usize, lparam: isize, id: usize, left_out: usize) -> isize {
        const WM_NCDESTROY: u32 = 0x0082;
        const WM_NCCALCSIZE: u32 = 0x0083;
        const WM_SIZING: u32 = 0x0214;
        const WM_EXITSIZEMOVE: u32 = 0x0232;
        // SAFETY: Windows calls this with a message for the window. With WM_NCCALCSIZE and a wparam
        // that is not zero comes a structure that begins with a RECT: the place of the window,
        // which the answer turns into that of its contents.
        unsafe {
            match message {
                WM_NCDESTROY => {
                    RemoveWindowSubclass(window, put_back, id);
                }
                // Comes before each new size, but not when the window is only moved. Setting the
                // procedure again changes nothing but `left_out`.
                WM_SIZING if left_out == 0 => {
                    SetWindowSubclass(window, put_back, id, 1);
                }
                WM_EXITSIZEMOVE if left_out != 0 => {
                    let answer = DefSubclassProc(window, message, wparam, lparam);
                    SetWindowSubclass(window, put_back, id, 0);
                    ask_again(window);
                    return answer;
                }
                _ => {}
            }
            if message != WM_NCCALCSIZE || wparam == 0 {
                return DefSubclassProc(window, message, wparam, lparam);
            }
            let place = lparam as *mut Rect;
            let [left, top, right, bottom] = *place;
            let answer = DefSubclassProc(window, message, wparam, lparam);
            if *place == [left, top + 1, right, bottom + 1] {
                *place = [left, top, right, bottom - left_out as i32];
            }
            answer
        }
    }

    let (mut whole, mut contents) = (Rect::default(), [0, 0]);
    // SAFETY: the window belongs to this thread, and what the pointers point to lives through the
    // calls. The margins are left, right, top and bottom.
    unsafe {
        let known = GetWindowRect(window, &mut whole) != 0 && ClientToScreen(window, &mut contents) != 0;
        if known && contents == [whole[0], whole[1] + 1] && SetWindowSubclass(window, put_back, 0, 0) != 0 {
            DwmExtendFrameIntoClientArea(window, &[0, 0, 0, 1]);
            ask_again(window);
        }
    }
}

/// Size of an entry of the sidebar, which is as wide as the sidebar.
const NAV_SIZE: egui::Vec2 = egui::vec2(62.0, 52.0);

/// An entry of the sidebar: an icon with its name below. The one whose page is shown stands
/// out, with a line at the edge of the window.
fn nav_button(ui: &mut egui::Ui, selected: bool, icon: MaterialIcon, short: &str, label: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(NAV_SIZE, egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    let palette = Palette::of(ui);
    let marked = response.hovered() || response.has_focus();
    if selected || marked {
        ui.painter().rect_filled(rect, 0, if selected { palette.surface } else { palette.surface_hovered });
    }
    if selected {
        ui.painter().rect_filled(rect.with_max_x(rect.left() + 2.0), 0, palette.accent);
    }
    let (sign, text) = match (selected, marked) {
        (true, _) => (palette.accent, palette.accent),
        (_, true) => (palette.strong, palette.strong),
        _ => (palette.soft, palette.muted),
    };
    theme::icon_at(ui, rect.center() - egui::vec2(0.0, 7.0), icon, 20.0, sign);
    theme::centred(ui, rect.center() + egui::vec2(0.0, 13.0), theme::caption(ui, short, 8.5, text));
    if short == label { response } else { response.on_hover_text(label) }
}

/// The summary of the day at the bottom of the phone page, written like the status bar.
fn day_summary(ui: &mut egui::Ui, lines: &[String]) {
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
        ui.add_space(2.0);
        // From the bottom up, so the last line comes first.
        for line in lines.iter().rev() {
            ui.label(egui::RichText::new(line).weak().small());
        }
    });
}

/// Room the summary takes, with a little space above it. In a narrow window its lines wrap.
fn summary_height(ui: &egui::Ui, lines: &[String]) -> f32 {
    let height = |line: &String| egui::WidgetText::from(egui::RichText::new(line).small()).into_galley(ui, Some(egui::TextWrapMode::Wrap), ui.available_width(), egui::TextStyle::Body).size().y;
    lines.iter().map(|line| height(line) + ui.spacing().item_spacing.y).sum::<f32>() + 5.0
}

/// What the history tells about the calls of one day.
#[derive(Debug, Default, PartialEq, Eq)]
struct DayStats {
    /// Time spent in calls.
    talked: Duration,
    /// Incoming calls that were not taken.
    missed: usize,
    /// Outgoing calls that nobody took, without those handed over while they rang.
    unreached: usize,
    /// How many different numbers the user talked with.
    people: usize,
}

impl DayStats {
    fn of(history: &[HistoryEntry], day: chrono::NaiveDate) -> DayStats {
        let mut stats = DayStats::default();
        let mut talked_with = std::collections::HashSet::new();
        // The newest calls are at the end.
        for entry in history.iter().rev().take_while(|entry| entry.started.date_naive() >= day).filter(|entry| entry.started.date_naive() == day) {
            match (entry.answered, entry.incoming) {
                (true, _) => {
                    stats.talked += entry.duration.unwrap_or_default();
                    talked_with.insert(number_key(&number_of(&entry.peer)));
                }
                (false, true) => stats.missed += 1,
                (false, false) if entry.forwarded => {}
                (false, false) => stats.unreached += 1,
            }
        }
        stats.people = talked_with.len();
        stats
    }
}

fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}

/// The number inside a display string like `Name (1234)`, or the string itself.
fn number_of(peer: &str) -> String {
    match (peer.rfind('('), peer.rfind(')')) {
        (Some(open), Some(close)) if open < close => peer[open + 1..close].to_string(),
        _ => peer.to_string(),
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.software {
            // Waiting for the screen with each picture holds up the window while it is moved or
            // resized, and a Remote Desktop session's screen is slow. So nothing waits for it ...
            let unsynced = eframe::SurfaceConfig { present_mode: eframe::wgpu::PresentMode::AutoNoVsync, desired_maximum_frame_latency: Some(1) };
            if frame.wgpu_surface_config().is_some_and(|config| config != unsynced) {
                frame.set_wgpu_surface_config(unsynced);
            }
            // ... and what repaints all the time (a spinner) is slowed down here instead.
            if let Some(wait) = self.last_frame.and_then(|last| SOFTWARE_FRAME.checked_sub(last.elapsed())) {
                std::thread::sleep(wait);
            }
            self.last_frame = Some(Instant::now());
        }
        self.poll_backend(ctx);
        self.update_address_books();
        if let Some(line) = self.agent.poll() {
            self.status_line = line;
        }
        // Whatever set the status line, the console of the debug build gets it too.
        if VERBOSE && self.status_line != self.echoed_status {
            self.echoed_status = self.status_line.clone();
            if !self.status_line.is_empty() {
                console(&self.status_line);
            }
        }
        self.update_window_place(ctx, frame);
        self.handle_close(ctx);
        self.update_ringer();
        self.update_popup(ctx);
        self.update_headset(ctx);
        self.update_busylight();
        self.update_updates(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        title_bar(ui, &self.title);
        window_edges(ui.ctx());
        if self.logged_in {
            self.main_screen(ui);
        } else {
            self.login_screen(ui);
            self.link_window(&ui.ctx().clone());
        }
        let ctx = ui.ctx().clone();
        self.update_window(&ctx);
        self.books_window(&ctx);
        self.statuses_window(&ctx);
        self.own_numbers_window(&ctx);
        self.call_popup(&ctx, frame);
        self.closing_notice(&ctx);
    }

    fn on_exit(&mut self) {
        self.store_window_place();
        self.save_pictures();
        // Normally the sign-off is through by now, see `handle_close`. This is for a window
        // closed in another way, e.g. during login: sign off and give the server a moment.
        if self.commands.is_some() {
            self.send(Command::Quit);
            std::thread::sleep(Duration::from_millis(1500));
        }
        if let Some(program) = self.restart.take() {
            // With what this one was started with, e.g. the profile.
            let _ = std::process::Command::new(program).args(std::env::args_os().skip(1)).spawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miphone::media::Law;

    /// winit makes only one event loop in a program, so all that needs real windows is in this test.
    #[cfg(windows)]
    #[test]
    fn the_contents_of_a_window_stay_in_their_place() {
        use egui_winit::winit::dpi::PhysicalSize;
        use egui_winit::winit::event_loop::EventLoop;
        use egui_winit::winit::platform::windows::EventLoopBuilderExtWindows;
        use egui_winit::winit::window::Window;
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let events = EventLoop::builder().with_any_thread(true).build().unwrap();
        // Made as eframe makes them, but never shown.
        let window = |decorations| {
            let look = egui::ViewportBuilder::default().with_decorations(decorations).with_visible(false);
            #[expect(deprecated, reason = "the other way needs a program that runs")]
            events.create_window(egui_winit::create_winit_window_attributes(&ctx, look)).unwrap()
        };
        // How far the contents begin below and right of the window itself.
        let offset = |window: &Window| {
            let (contents, whole) = (window.inner_position().unwrap(), window.outer_position().unwrap());
            (contents.x - whole.x, contents.y - whole.y)
        };
        // What Windows sends while the user drags an edge.
        let send = |window: &Window, message: u32| {
            use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
            #[link(name = "user32")]
            unsafe extern "system" {
                fn SendMessageW(window: *mut std::ffi::c_void, message: u32, wparam: usize, lparam: isize) -> isize;
            }
            let RawWindowHandle::Win32(handle) = window.window_handle().unwrap().as_raw() else { unreachable!() };
            let mut place = [0_i32; 4];
            // SAFETY: the window exists, and the RECT that comes with WM_SIZING lives through the call.
            unsafe { SendMessageW(handle.hwnd.get() as *mut std::ffi::c_void, message, 0, (&raw mut place) as isize) };
        };
        let (own, framed) = (window(false), window(true));
        let frame = offset(&framed);
        assert_eq!(offset(&own), (0, 1), "no longer moved: does `show_sharply` still have to bring the shadow?");
        let (place, size) = (own.outer_position().unwrap(), own.outer_size());
        for _ in 0..2 {
            finish_windows();
            assert_eq!((offset(&own), own.outer_position().unwrap(), own.outer_size(), own.inner_size()), ((0, 0), place, size, size));
        }
        // Windows asks for the place again with every new size.
        let size = PhysicalSize::new(500, 300);
        let _ = own.request_inner_size(size);
        assert_eq!((offset(&own), own.inner_size(), own.outer_size()), ((0, 0), size, size));
        // While an edge is dragged the last row is left out, and only then: the size that is kept
        // for the next start is that of the contents.
        const WM_SIZING: u32 = 0x0214;
        const WM_EXITSIZEMOVE: u32 = 0x0232;
        for size in [PhysicalSize::new(500, 340), PhysicalSize::new(460, 340)] {
            send(&own, WM_EXITSIZEMOVE); // the end of a move
            assert_eq!(own.inner_size(), own.outer_size());
            send(&own, WM_SIZING);
            let _ = own.request_inner_size(size);
            let less = PhysicalSize::new(size.width, size.height - 1);
            assert_eq!((offset(&own), own.inner_size(), own.outer_size()), ((0, 0), less, size));
            finish_windows(); // as with every picture
            assert_eq!(own.inner_size(), less);
            send(&own, WM_EXITSIZEMOVE);
            assert_eq!((offset(&own), own.inner_size(), own.outer_size()), ((0, 0), size, size));
        }
        // Only winit's own move is taken back, no other answer.
        assert!(frame.1 > 1 && offset(&framed) == frame, "one with a frame is left alone");
        own.set_decorations(true);
        assert_eq!(offset(&own), frame);
        // Every window of the program gets this by being drawn.
        let (frame, slide, clicked) = (eframe::Frame::_new_kittest(), popup::Slide::new(popup::Corner::TopLeft), popup::Clicked::default());
        for popup in [false, true] {
            let own = window(false);
            let draw = |ui: &mut egui::Ui| match popup {
                true => popup::show(ui.ctx(), &frame, &slide, popup::Content { peer: "1001".into(), queue: None, photo: None, talk: None }, &clicked),
                false => window_edges(ui.ctx()),
            };
            ctx.run_ui(egui::RawInput::default(), draw).textures_delta.clear();
            assert_eq!(offset(&own), (0, 0), "popup: {popup}");
        }
    }

    /// Only its second picture brings a dialog onto the screen, so that one must not fail to come.
    #[cfg(windows)]
    #[test]
    fn a_dialog_is_shown_by_its_second_picture() {
        // In place of eframe: draws the window and notes which one it was and whether it is shown.
        let drawn = std::rc::Rc::new(std::cell::Cell::new(None));
        let note = drawn.clone();
        egui::Context::set_immediate_viewport_renderer(move |ctx, mut window| {
            let id = window.ids.this;
            note.set(Some((id, window.builder.visible)));
            let input = egui::RawInput { viewport_id: id, viewports: std::iter::once((id, Default::default())).collect(), ..Default::default() };
            ctx.run_ui(input, |ui| (window.viewport_ui_cb)(ui)).textures_delta.clear();
        });
        for dialog in ["books", "managestatus", "mynumbers"] {
            let PhonePage { mut app, ctx, .. } = PhonePage::new(dialog);
            ctx.set_embed_viewports(false);
            let mut input = egui::RawInput::default();
            for shown in [false, true, true] {
                let mut output = ctx.run_ui(input.clone(), |ui| {
                    app.books_window(ui.ctx());
                    app.statuses_window(ui.ctx());
                    app.own_numbers_window(ui.ctx());
                });
                output.textures_delta.clear();
                let (id, visible) = drawn.take().expect("a window");
                assert_eq!(visible, Some(shown), "{dialog}");
                assert!(shown || output.viewport_output[&egui::ViewportId::ROOT].repaint_delay.is_zero(), "{dialog}: the next picture is asked for");
                input.viewports.insert(id, Default::default());
            }
        }
    }

    #[test]
    fn title_bar_icon_has_its_frame_on_all_sides() {
        for (wanted, width) in [(16, 16), (20, 20), (25, 24), (30, 32), (40, 40), (59, 64)] {
            let image = bitmap_in_ico(ICO, wanted).expect("bitmap");
            assert_eq!(image.size, [width, width], "{wanted}");
            let (last, middle) = (image.size[0] - 1, image.size[0] / 2);
            // From 40 pixels on there is a margin around the frame, and its edge is smoothed.
            let turquoise = |at: &dyn Fn(usize) -> (usize, usize)| (0..4).any(|i| image[at(i)].g() > 150 && image[at(i)].a() > 150);
            assert!(turquoise(&|i| (i, middle)), "{wanted}: left");
            assert!(turquoise(&|i| (last - i, middle)), "{wanted}: right");
            assert!(turquoise(&|i| (middle, i)), "{wanted}: top");
            assert!(turquoise(&|i| (middle, last - i)), "{wanted}: bottom");
        }
        assert!(bitmap_in_ico(b"", 20).is_none());
        assert!(bitmap_in_ico(&ICO[..400], 20).is_none(), "truncated file");
    }

    #[test]
    fn finds_png_in_icon_file() {
        // Directory with a 32 px bitmap entry and a 256 px PNG entry.
        let mut ico = vec![0, 0, 1, 0, 2, 0];
        let png = b"\x89PNG....";
        let bmp = [40u8, 0, 0, 0];
        let entry = |width: u8, len: usize, offset: usize| {
            let mut e = vec![width, width, 0, 0, 1, 0, 32, 0];
            e.extend((len as u32).to_le_bytes());
            e.extend((offset as u32).to_le_bytes());
            e
        };
        ico.extend(entry(32, bmp.len(), 38));
        ico.extend(entry(0, png.len(), 42));
        ico.extend(bmp);
        ico.extend(png);
        assert_eq!(largest_png_in_ico(&ico), Some(&png[..]));
        assert_eq!(largest_png_in_ico(&ico[..40]), None, "truncated file");
        assert_eq!(largest_png_in_ico(b""), None);
        // The real icon contains a PNG image that decodes.
        assert!(window_icon().width >= 64);
    }

    #[test]
    fn history_entries_survive_storage() {
        let record = CallRecord { peer: "Erika Muster (1001)".into(), incoming: true, answered: true, forwarded: false, started: 1_800_000_000, duration_secs: Some(75) };
        let entry = HistoryEntry::from_record(record.clone());
        assert_eq!(entry.duration, Some(Duration::from_secs(75)));
        assert_eq!(entry.to_record(), record);
        let missed = CallRecord { answered: false, duration_secs: None, ..record };
        assert_eq!(HistoryEntry::from_record(missed.clone()).to_record(), missed);
    }

    #[test]
    fn theme_names_roundtrip() {
        for theme in [egui::ThemePreference::Light, egui::ThemePreference::Dark, egui::ThemePreference::System] {
            assert_eq!(theme_from_name(theme_name(theme)), theme);
        }
        // Unknown or missing values (first start) mean "follow the system".
        assert_eq!(theme_from_name(""), egui::ThemePreference::System);
    }

    fn contact(first: &str, last: &str, number: &str) -> Contact {
        Contact {
            id: format!("{first}-{last}"),
            first_name: first.into(),
            last_name: last.into(),
            department: "Vertrieb".into(),
            phones: vec![micollab::Phone { number: number.into(), label: "Work".into() }],
            ..Contact::default()
        }
    }

    #[test]
    fn contact_form_roundtrips() {
        let form = ContactForm {
            first_name: " Petra ".into(),
            last_name: "Klein".into(),
            company: "Beispiel Handwerk".into(),
            email: "petra@example.org".into(),
            numbers: ["".into(), " 0170 1234567 ".into(), "030 5550100".into()],
            ..ContactForm::default()
        };
        assert!(form.complete() && !ContactForm { company: "Nur Firma".into(), ..ContactForm::default() }.complete());
        let mut contact = form.contact();
        assert_eq!((contact.name().as_str(), contact.id.as_str(), contact.presence_id.as_ref()), ("Petra Klein", "", None));
        let phones: Vec<(&str, &str)> = contact.phones.iter().map(|p| (p.label.as_str(), p.number.as_str())).collect();
        assert_eq!(phones, vec![("Mobil", "0170 1234567"), ("Privat", "030 5550100")], "empty numbers are left out");

        // Opened again, every value is in its field and saving changes nothing.
        contact.id = "own-7".into();
        let again = ContactForm::edit(&contact);
        assert_eq!((again.id.as_str(), again.first_name.as_str(), &again.numbers), ("own-7", "Petra", &["".to_string(), "0170 1234567".into(), "030 5550100".into()]));
        assert_eq!(again.contact(), contact);
        // A number to save goes to the field of its kind.
        assert_eq!(ContactForm::for_number(" +49 170 1234567 ").numbers, [String::new(), "+49 170 1234567".into(), String::new()]);
        assert_eq!(ContactForm::for_number("030 5550100").numbers, ["030 5550100".to_string(), String::new(), String::new()]);
        // Numbers of a kind the form does not know are kept in the free fields.
        let foreign = Contact { phones: vec![contact.phones[0].clone(), micollab::Phone { number: "1001".into(), label: "Work".into() }], ..contact };
        assert_eq!(ContactForm::edit(&foreign).numbers, ["1001".to_string(), "0170 1234567".into(), String::new()]);
    }

    #[test]
    fn reads_profile_from_command_line() {
        let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>().into_iter();
        assert_eq!(profile_in(args(&["--profile:buero"])).as_deref(), Some("buero"));
        assert_eq!(profile_in(args(&["--demo=call", "--profile=zwei"])).as_deref(), Some("zwei"));
        assert_eq!(profile_in(args(&["--demo", "profile:x"])), None);
        // An empty name is passed on and refused when the store is opened.
        assert_eq!(profile_in(args(&["--profile:"])).as_deref(), Some(""));
        assert_eq!(profile_in(args(&["--profiles:x", "--other:y"])), None);
    }

    #[test]
    fn reads_graphics_interface_from_command_line() {
        let graphics = |list: &[&str]| graphics_in(list.iter().map(|a| a.to_string()).collect::<Vec<_>>().into_iter());
        assert_eq!(graphics(&["--profile:buero", "--graphics:vulkan"]), Some(Backends::VULKAN));
        assert_eq!(graphics(&["--graphics=GL"]), Some(Backends::GL));
        // DirectX is there on Windows only. Elsewhere, and with a name unknown to all, the
        // program starts as if nothing had been said.
        assert_eq!(graphics(&["--graphics:dx12"]), cfg!(windows).then_some(Backends::DX12));
        assert_eq!(graphics(&["--graphics:dx12,vulkan"]), Some(if cfg!(windows) { Backends::DX12 | Backends::VULKAN } else { Backends::VULKAN }));
        for nothing in ["--graphics:", "--graphics", "--graphics:noop", "--graphics:directdraw", "--demo"] {
            assert_eq!(graphics(&[nothing]), None, "{nothing}");
        }
    }

    #[test]
    fn searches_contacts() {
        let c = contact("Erika", "Muster", "+49 30 1234-56");
        for needle in ["", "eri", "muster", "erika mu", "vertrieb", "3012", "+4930", "34-56"] {
            assert!(contact_matches(&c, needle), "{needle:?} should match");
        }
        for needle in ["max", "technik", "999"] {
            assert!(!contact_matches(&c, needle), "{needle:?} should not match");
        }
        assert!(contact_matches(&c, "muster, er"));
        assert_eq!(dial_key("+49 (30) 12-34"), "+49301234");
    }

    #[test]
    fn compares_numbers_written_differently() {
        // One national number in every form a telephone system or a contact may use.
        for written in ["+49 170 1234567", "0049 170 1234567", "00170 1234567", "0170 1234567", "+49 (0) 170 1234567", "0170/123-4567"] {
            assert_eq!(number_key(written), "01701234567", "{written}");
        }
        // Extensions, short numbers and numbers of other countries stay as they are.
        for (written, key) in [("1001", "1001"), ("8*1002", "81002"), ("0", "0"), ("00", "00"), ("110", "110"), ("+33 1 23 45", "+3312345"), ("", "")] {
            assert_eq!(number_key(written), key, "{written}");
        }
        // A contact saved with +49 is found by a search in the national form and the other way round.
        let c = contact("Erika", "Muster", "+49 170 1234567");
        assert!(contact_matches(&c, "0170 123") && contact_matches(&c, "+49170") && contact_matches(&c, "4567"));
        assert!(contact_matches(&contact("Max", "Beispiel", "0170 1234567"), "+49 170 12"));
        assert!(!contact_matches(&c, "0171"));
    }

    #[test]
    fn suggests_contacts_for_the_number_dialled() {
        let mut list = vec![contact("Erika", "Muster", "+49 30 1234567"), contact("Max", "Beispiel", "1002"), contact("", "", "1003"), contact("Petra", "Klein", "030 1234567")];
        let names = |list: &[Contact], typed: &str| suggestions(list.iter(), typed).into_iter().map(|s| s.name).collect::<Vec<_>>();
        // The number as typed and as written may differ; the first of two with the same counts.
        for typed in ["030", "030 123", "+4930", "0049 30 1", "0301234567"] {
            assert_eq!(names(&list, typed), ["Erika Muster"], "{typed}");
        }
        assert_eq!(suggestions(list.iter(), "030")[0].number, "+49 30 1234567", "as the contact has it");
        assert_eq!(names(&list, "100"), ["Max Beispiel"], "nobody without a name");
        // Too short, in the middle of a number, or nobody's.
        for typed in ["", "03", "abc", "234", "0301234568"] {
            assert!(names(&list, typed).is_empty(), "{typed}");
        }
        list.extend((0..9).map(|i| contact("Nr", "X", &format!("555{i}"))));
        assert_eq!(names(&list, "555").len(), SUGGESTIONS_SHOWN);
    }

    /// The texts of a picture and where they are.
    fn texts(output: &egui::FullOutput) -> Vec<(String, egui::Pos2)> {
        let text = |clipped: &egui::epaint::ClippedShape| if let egui::Shape::Text(text) = &clipped.shape { Some((text.galley.text().to_string(), text.visual_bounding_rect().center())) } else { None };
        output.shapes.iter().filter_map(text).collect()
    }

    /// The phone page without a window, operated by mouse and keyboard.
    struct PhonePage {
        app: App,
        ctx: egui::Context,
        time: f64,
        pointer: egui::Pos2,
        /// The texts of the last picture and where they are.
        texts: Vec<(String, egui::Pos2)>,
        commands: mpsc::Receiver<Command>,
        /// The user's name with its menu is drawn above the page.
        header: bool,
        /// The window is in use, not another program.
        focused: bool,
    }

    impl PhonePage {
        fn new(variant: &str) -> PhonePage {
            let ctx = egui::Context::default();
            let mut app = App::empty(&eframe::CreationContext::_new_kittest(ctx.clone()));
            ctx.set_zoom_factor(1.0);
            app.enter_demo(variant);
            let (tx, commands) = mpsc::channel(16);
            app.commands = Some(tx);
            let mut page = PhonePage { app, ctx, time: 0.0, pointer: egui::pos2(5.0, 5.0), texts: Vec::new(), commands, header: false, focused: true };
            page.draw(0.1, vec![]);
            page.draw(0.1, vec![]);
            page
        }

        fn draw(&mut self, seconds: f64, events: Vec<egui::Event>) {
            self.time += seconds;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(340.0, 590.0));
            let input = egui::RawInput { screen_rect: Some(screen), time: Some(self.time), events, focused: self.focused, ..Default::default() };
            let (app, header) = (&mut self.app, self.header);
            let mut output = self.ctx.run_ui(input, |ui| {
                if header {
                    egui::Panel::top("header").exact_size(54.0).show(ui, |ui| app.own_lines(ui));
                }
                egui::CentralPanel::default().show(ui, |ui| app.phone_page(ui));
            });
            output.textures_delta.clear(); // nothing is drawn for real
            self.texts = texts(&output);
        }

        fn shows(&self, text: &str) -> bool {
            self.texts.iter().any(|(shown, _)| shown == text)
        }

        fn point_at(&mut self, text: &str) {
            self.pointer = self.texts.iter().find(|(shown, _)| shown == text).unwrap_or_else(|| panic!("{text:?} is not shown")).1;
            self.draw(0.1, vec![egui::Event::PointerMoved(self.pointer)]);
            // What opens under a moved pointer is drawn one picture later.
            self.draw(0.1, vec![]);
        }

        fn button(&mut self, pressed: bool, seconds: f64) {
            let event = egui::Event::PointerButton { pos: self.pointer, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            self.draw(seconds, vec![event]);
        }

        fn click(&mut self, text: &str) {
            self.point_at(text);
            self.button(true, 0.1);
            self.button(false, 0.1);
            self.draw(0.1, vec![]);
        }

        fn type_text(&mut self, text: &str) {
            self.draw(0.1, vec![egui::Event::Text(text.into())]);
            self.draw(0.1, vec![]);
            self.draw(0.1, vec![]);
        }
    }

    #[test]
    fn dials_with_the_pad_and_holds_the_zero_for_plus() {
        let mut page = PhonePage::new("phone");
        page.point_at("0");
        page.button(true, 0.1);
        page.draw(0.3, vec![]);
        assert_eq!(page.app.dial, "", "not held long enough yet");
        page.draw(0.3, vec![]);
        page.draw(0.1, vec![]);
        assert_eq!(page.app.dial, "+", "once, however long it is held");
        page.button(false, 0.05);
        page.draw(0.1, vec![]);
        assert_eq!(page.app.dial, "+", "letting go adds no 0");
        for key in ["4", "9", "0", "0"] {
            page.click(key);
        }
        assert_eq!(page.app.dial, "+4900");
        page.click(ICON_BACKSPACE.codepoint);
        assert_eq!(page.app.dial, "+490");
    }

    #[test]
    fn a_double_right_click_below_the_pad_chooses_the_widget() {
        let mut page = PhonePage::new("phone");
        let shown = |page: &PhonePage| page.texts.iter().map(|(text, _)| text.clone()).collect::<Vec<_>>();
        let before = shown(&page);
        let right_click = |page: &mut PhonePage| {
            for pressed in [true, false] {
                let event = egui::Event::PointerButton { pos: page.pointer, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() };
                page.draw(0.05, vec![event]);
            }
            page.draw(0.05, vec![]);
        };
        // Between the call button and the summary of the day.
        page.pointer = egui::pos2(170.0, 535.0);
        page.draw(0.1, vec![egui::Event::PointerMoved(page.pointer)]);
        page.draw(1.0, vec![]);
        assert_eq!(shown(&page), before, "nothing shows that there is something");
        right_click(&mut page);
        assert!(!page.shows(Widget::History.label()), "one click does nothing");
        right_click(&mut page);
        assert!(page.shows(Widget::Empty.label()) && page.shows(Widget::History.label()));
        page.click(Widget::History.label());
        page.draw(1.0, vec![]);
        assert!(page.app.widget_below_pad == Widget::History);
        assert!(!page.shows(Widget::Empty.label()), "the menu has closed");
        let latest = page.app.named("1002");
        assert!(page.shows(&latest), "{:?}", page.texts);
    }

    #[test]
    fn the_pad_stays_in_its_place_with_any_widget() {
        let mut page = PhonePage::new("phone");
        let keys = |page: &PhonePage| page.texts.iter().filter(|(text, _)| ["1", "5", "0", ICON_CALL.codepoint].contains(&text.as_str())).cloned().collect::<Vec<_>>();
        let before = keys(&page);
        assert_eq!(before.len(), 4);
        for widget in Widget::ALL {
            page.app.widget_below_pad = widget;
            page.draw(0.1, vec![]);
            assert_eq!(keys(&page), before, "{widget:?}");
        }
    }

    #[test]
    fn the_cat_moves_and_leaves_the_pad_alone() {
        let mut page = PhonePage::new("cat");
        // It begins sitting left of the middle.
        for (x, purrs) in [(280.0, false), (174.0, true)] {
            page.pointer = egui::pos2(x, 545.0);
            page.draw(0.1, vec![egui::Event::PointerMoved(page.pointer)]);
            page.button(true, 0.1);
            page.button(false, 0.1);
            assert_eq!(page.app.cat.purrs(), purrs, "clicked at {x}");
        }
        for _ in 0..200 {
            page.draw(0.125, vec![]);
        }
        page.click("5");
        assert_eq!(page.app.dial, "5");
    }

    #[test]
    fn the_dog_barks_until_the_call_is_taken() {
        let mut page = PhonePage::new("bark");
        assert!(page.app.dog.barks());
        page.draw(5.0, vec![]);
        assert!(page.app.dog.barks());
        let call = page.app.state.call.clone().unwrap();
        page.app.state.call = Some(CallSnapshot { phase: CallPhase::Active, ..call });
        page.draw(0.1, vec![]);
        assert!(!page.app.dog.barks(), "in the call it is quiet");
        // One made from here is no reason to bark.
        let call = page.app.state.call.clone().unwrap();
        page.app.state.call = Some(CallSnapshot { phase: CallPhase::Dialing, incoming: false, ..call });
        page.draw(0.1, vec![]);
        assert!(!page.app.dog.barks());
        page.app.state.call = None;
        page.pointer = egui::pos2(174.0, 545.0);
        page.draw(0.1, vec![egui::Event::PointerMoved(page.pointer)]);
        page.button(true, 0.1);
        page.button(false, 0.1);
        assert!(page.app.dog.gives_paw());
    }

    #[test]
    fn a_double_click_on_a_recent_call_takes_its_number() {
        let mut page = PhonePage::new("phone");
        page.app.widget_below_pad = Widget::History;
        page.draw(0.1, vec![]);
        // The second call from the top.
        let call = page.app.named("0170 1234567");
        page.point_at(&call);
        let click = |page: &mut PhonePage| {
            page.button(true, 0.05);
            page.button(false, 0.05);
        };
        click(&mut page);
        assert_eq!(page.app.dial, "", "one click does nothing");
        click(&mut page);
        page.draw(0.1, vec![]);
        page.draw(0.1, vec![]);
        assert_eq!(page.app.dial, "0170 1234567");
        assert!(page.app.suggestions.as_ref().is_some_and(|(_, found)| found.is_empty()), "no list covers the keys");
        assert!(page.commands.try_recv().is_err(), "nobody is called");
    }

    #[test]
    fn offers_contacts_but_not_under_the_mouse_on_the_pad() {
        let mut page = PhonePage::new("phone");
        for key in ["1", "0", "0", "1"] {
            page.click(key);
            assert!(!page.shows("Erika Muster"), "the list would cover the keys being clicked");
        }
        // Away from the keys the list comes up, and a click in it calls.
        page.pointer = egui::pos2(5.0, 5.0);
        page.draw(0.1, vec![egui::Event::PointerMoved(page.pointer)]);
        page.draw(0.1, vec![]);
        page.draw(0.1, vec![]);
        page.click("Erika Muster");
        assert!(matches!(page.commands.try_recv(), Ok(Command::Call(number)) if number == "1001"));
        assert_eq!(page.app.dial, "");

        // During a call the number is only taken, to transfer the call to it.
        let mut page = PhonePage::new("call");
        page.app.dial = "1002".into();
        page.draw(0.1, vec![]);
        page.draw(0.1, vec![]);
        page.click("Max Beispiel");
        assert_eq!(page.app.dial, "1002");
        assert!(page.commands.try_recv().is_err() && !page.shows("Max Beispiel"));
    }

    #[test]
    fn disconnects_and_connects_the_phone() {
        let mut page = PhonePage::new("status");
        page.header = true;
        for _ in 0..3 {
            page.draw(0.1, vec![]);
        }
        page.click("Trennen");
        assert!(matches!(page.commands.try_recv(), Ok(Command::Disconnect)));
        assert!(page.app.offline.is_none(), "not before the server was told");
        page.app.state.registered = false;
        page.app.offline = Some(End::Evicted);
        page.draw(0.1, vec![]);
        page.draw(0.1, vec![]);
        assert!(page.shows(offline_text(End::Evicted)) && !page.shows("Trennen"));
        page.click("Verbinden");
        assert!(matches!(page.commands.try_recv(), Ok(Command::Connect)));
        assert!(page.app.offline.is_none());
        // Not during a call, which would end.
        let mut page = PhonePage::new("call");
        (page.header, page.app.demo_status_menu) = (true, true);
        for _ in 0..3 {
            page.draw(0.1, vec![]);
        }
        page.click("Trennen");
        assert!(page.commands.try_recv().is_err());
    }

    #[test]
    fn changes_and_deletes_the_personal_message() {
        let mut page = PhonePage::new("phone");
        let (tx, mut changes) = mpsc::channel(4);
        (page.header, page.app.status_choice) = (true, Some(tx));
        page.draw(0.1, vec![]);
        page.draw(0.1, vec![]);
        let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let all = || egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
        let mut sent = || if let Ok(OwnChange::Message(text)) = changes.try_recv() { Some(text) } else { None };

        // With a number in the field, which neither the digits nor Enter are to touch.
        page.app.dial = "1002".into();
        page.click("Bis 12 Uhr im Termin");
        page.draw(0.1, vec![all()]);
        page.type_text("Bis 15 Uhr");
        page.draw(0.1, vec![egui::Event::Text("0".into()), key(egui::Key::Enter)]);
        page.draw(0.1, vec![]);
        assert_eq!(sent().as_deref(), Some("Bis 15 Uhr0"));
        assert!(page.shows("Bis 15 Uhr0"), "shown at once");
        assert_eq!(page.app.dial, "1002");
        assert!(page.commands.try_recv().is_err(), "no call");

        // Going to another program and back leaves the field open and sends nothing.
        page.click("Bis 15 Uhr0");
        page.type_text(" im");
        page.focused = false;
        page.draw(0.1, vec![]);
        page.draw(0.1, vec![]);
        assert_eq!(sent(), None);
        page.focused = true;
        page.type_text(" Haus");
        page.draw(0.1, vec![key(egui::Key::Enter)]);
        assert_eq!(sent().as_deref(), Some("Bis 15 Uhr0 im Haus"));
        page.app.own_message.on_refused();
        page.app.own_message.on_server(Some("Bis 15 Uhr0".into()));
        page.draw(0.1, vec![]);

        // Escape leaves it, and so does a click elsewhere without a change, even if another
        // client changed the message meanwhile.
        page.click("Bis 15 Uhr0");
        page.type_text("x");
        page.draw(0.1, vec![key(egui::Key::Escape)]);
        page.draw(0.1, vec![]);
        assert!(page.shows("Bis 15 Uhr0"));
        page.click("Bis 15 Uhr0");
        page.app.own_message.on_server(Some("Im Lager".into()));
        page.click("5");
        assert!(page.shows("Im Lager"));
        assert_eq!(sent(), None);
        // With a change the click elsewhere saves.
        page.click("Im Lager");
        page.type_text(" 2");
        page.click("5");
        assert_eq!(sent().as_deref(), Some("Im Lager 2"));

        // The server refuses: what it has is shown again.
        page.app.own_message.on_refused();
        page.draw(0.1, vec![]);
        assert!(page.shows("Im Lager"));
        page.click(egui_material_icons::icons::ICON_CLOSE.codepoint);
        assert_eq!(sent().as_deref(), Some(""));
        assert!(page.shows("Nachricht eingeben ..."));
        // A notification that does not name the message says nothing about it.
        page.app.own_message.on_server(None);
        assert_eq!(page.app.own_message.text(), Some(""));
        page.app.logout();
        page.draw(0.1, vec![]);
        assert!(!page.app.own_message.known() && !page.shows("Nachricht eingeben ..."));
    }

    #[test]
    fn waits_until_the_user_connects_again() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let (tx, mut rx) = mpsc::channel(8);
        for command in [Command::Disconnect, Command::Hangup, Command::Connect, Command::Mute(true), Command::Quit] {
            tx.try_send(command).unwrap();
        }
        assert!(runtime.block_on(connect_again(&mut rx)));
        assert!(!runtime.block_on(connect_again(&mut rx)), "the user quits");
        drop(tx);
        assert!(!runtime.block_on(connect_again(&mut rx)));
    }

    #[test]
    fn says_that_teams_manages_the_status() {
        let mut page = PhonePage::new("status");
        let shown = |page: &mut PhonePage| {
            let (app, ctx) = (&mut page.app, page.ctx.clone());
            let mut output = egui::FullOutput::default();
            for _ in 0..3 {
                output = ctx.run_ui(egui::RawInput::default(), |ui| app.own_status(ui, 200.0));
                output.textures_delta.clear();
            }
            texts(&output).into_iter().map(|(text, _)| text).collect::<Vec<_>>()
        };
        let note = |texts: &[String]| texts.iter().any(|text| text.contains("Microsoft Teams"));
        let listed = |texts: &[String]| texts.iter().any(|text| text == "Im Büro");
        let texts = shown(&mut page);
        assert!(listed(&texts) && !note(&texts), "{texts:?}");
        page.app.status_from_teams = Some(true);
        let texts = shown(&mut page);
        assert!(note(&texts) && !listed(&texts), "{texts:?}");
        // Until the server has told, the current status gives it away; after that it does not count.
        page.app.current_status.as_mut().unwrap().from_teams = true;
        page.app.status_from_teams = None;
        assert!(note(&shown(&mut page)));
        page.app.status_from_teams = Some(false);
        assert!(listed(&shown(&mut page)));
    }

    #[test]
    fn popup_shows_a_call_that_came_in() {
        let mut app = PhonePage::new("incoming").app;
        assert_eq!(app.popup_call(), Some(popup::Content { peer: "Erika Muster (1001)".into(), queue: None, photo: None, talk: None }));
        app.popup_corner = None;
        assert_eq!(app.popup_call(), None, "switched off");
        app.popup_corner = Some(Corner::TopLeft);
        app.closing = Some(Instant::now());
        assert_eq!(app.popup_call(), None, "about to be declined");
        // Once answered it is watched in the main window while that is in use. Elsewhere the
        // popup stays and follows the call, unless the user closes it.
        let mut app = PhonePage::new("call").app;
        assert_eq!(app.popup_call(), None);
        app.elsewhere = true;
        let talk = |app: &App| app.popup_call().and_then(|content| content.talk).map(|talk| (talk.held, talk.muted));
        assert_eq!(talk(&app), Some((false, false)));
        let call = app.state.call.as_mut().unwrap();
        (call.phase, call.muted) = (CallPhase::Held, true);
        assert_eq!(talk(&app), Some((true, true)));
        app.popup_closed = true;
        assert_eq!(app.popup_call(), None);
        app.popup_closed = false;
        // No sample covers that the main window is in use.
        app.elsewhere = false;
        app.popup_preview = Some(Instant::now());
        assert_eq!(app.popup_call(), None);
        app.state.call = None;
        assert!(app.popup_call().is_some());
    }

    #[test]
    fn popup_shows_a_call_in_progress_while_the_user_is_elsewhere() {
        let mut page = PhonePage::new("dialing");
        let (app, ctx) = (&mut page.app, page.ctx.clone());
        // The windows with their focus, as the program is told; whether the popup is there.
        let popup = |app: &mut App, windows: &[(egui::ViewportId, bool)]| {
            let info = |focused| egui::ViewportInfo { focused: Some(focused), ..Default::default() };
            let viewports = windows.iter().map(|(id, focused)| (*id, info(*focused))).collect();
            let mut output = ctx.run_ui(egui::RawInput { viewports, ..Default::default() }, |ui| app.update_popup(ui.ctx()));
            output.textures_delta.clear();
            app.popup_call()
        };
        let (main, books) = (egui::ViewportId::ROOT, egui::ViewportId::from_hash_of("address_books"));
        let wait = |app: &mut App| app.elsewhere_since = Instant::now().checked_sub(LEAVE_GRACE);
        assert_eq!(popup(app, &[(main, true)]), None);
        assert_eq!(popup(app, &[(main, false)]), None, "may be on the way to another window of the program");
        wait(app);
        let content = popup(app, &[(main, false)]).expect("the popup");
        assert_eq!(content.talk, Some(popup::Talk { since: None, held: false, muted: false }));
        assert!(content.photo.is_some());
        // A click on the popup gives it the focus, and it stays.
        assert!(popup(app, &[(main, false), (popup::viewport(), true)]).is_some());
        assert_eq!(popup(app, &[(main, false), (books, true)]), None, "another window of the program");
        wait(app);
        assert!(popup(app, &[(main, false), (books, false)]).is_some());
        // It follows the call when the other side answers, and goes with the return.
        app.on_state(Snapshot { call: Some(CallSnapshot { phase: CallPhase::Active, ..app.state.call.clone().unwrap() }), ..Snapshot::default() }, &page.ctx);
        assert!(popup(app, &[(main, false)]).unwrap().talk.unwrap().since.is_some());
        assert_eq!(popup(app, &[(main, true)]), None);
        // One that came in rings in the popup in any case. Answered there it stays only if the
        // main window was not in use before the click.
        let call = |phase| Some(CallSnapshot { incoming: true, phase, ..page.app.state.call.clone().unwrap() });
        let (rings, answered) = (call(CallPhase::Incoming), call(CallPhase::Active));
        let app = &mut page.app;
        for used in [true, false] {
            app.state.call = rings.clone();
            assert!(popup(app, &[(main, used)]).is_some());
            if !used {
                wait(app);
                assert!(popup(app, &[(main, false)]).is_some());
            }
            let clicked = [(main, false), (popup::viewport(), true)];
            assert!(popup(app, &clicked).is_some());
            app.state.call = answered.clone();
            assert_eq!(popup(app, &clicked).is_some(), !used);
        }
    }

    #[test]
    fn a_call_the_user_makes_can_be_muted_and_ended_before_it_is_answered() {
        let mut page = PhonePage::new("dialing");
        for choice in [popup::Choice::Mute(true), popup::Choice::HangUp] {
            *page.app.popup_clicked.lock().unwrap() = Some(choice);
            page.app.update_popup(&page.ctx);
            let sent = page.commands.try_recv().expect("a command");
            assert!(matches!((choice, sent), (popup::Choice::Mute(_), Command::Mute(true)) | (popup::Choice::HangUp, Command::Hangup)));
        }
        page.click(tr!("Stumm", "Mute"));
        assert!(matches!(page.commands.try_recv(), Ok(Command::Mute(true))));
        page.click(tr!("Abbrechen", "Cancel"));
        assert!(matches!(page.commands.try_recv(), Ok(Command::Hangup)));
    }

    fn call_event(name: &str, cause: &str, call: &str, primary: &str, features: u32, other: &str) -> cti::CallEvent {
        let event = serde_json::json!({ "EVENT__NAME": name, "EVENT_CAUSE_TEXT": cause, "SESSION_ID": call, "PRIMARY_CALL_ID": primary, "THIS_DEVICE_NUM": "1000",
            "ALLOWED_FEATURES": features.to_string(), "DI2_OTHER_DEVICE_DN": other, "DI2_OTHER_DEVICE_NAME": other });
        cti::CallEvent::parse(&event).unwrap()
    }

    /// The page of an agent with a call, and what the server is asked for.
    fn agent_page(variant: &str) -> (PhonePage, mpsc::Receiver<cti::Request>) {
        let mut page = PhonePage::new(variant);
        assert!(page.app.store.is_none() && !page.app.store_usable, "a test must not write into the real history");
        page.app.history.clear();
        let (tx, requests) = mpsc::channel(4);
        (page.app.number, page.app.acd, page.app.call_requests) = (Some("1000".into()), true, Some(tx));
        page.draw(0.1, vec![]);
        page.draw(0.1, vec![]);
        (page, requests)
    }

    fn asked_for(requests: &mut mpsc::Receiver<cti::Request>) -> Option<(String, String)> {
        requests.try_recv().ok().map(|r| (r.session, r.body["feature"].as_str().unwrap().to_string()))
    }

    fn written(app: &App) -> Vec<(String, bool)> {
        app.history.iter().map(|e| (number_of(&e.peer), e.answered)).collect()
    }

    #[test]
    fn an_agent_consults_somebody_and_goes_back() {
        let (mut page, mut requests) = agent_page("call");
        page.app.dial = "10 02".into();
        page.draw(0.1, vec![]);
        page.draw(0.1, vec![]);
        page.pointer = egui::pos2(5.0, 5.0);
        // Not known to the telephone system yet: only the transfer is possible.
        page.click("Rückfrage");
        assert_eq!(asked_for(&mut requests), None);
        page.app.on_call_event(&call_event("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001"));
        page.draw(0.1, vec![]);
        page.click("Rückfrage");
        let request = requests.try_recv().unwrap();
        assert_eq!((request.session.as_str(), &request.body["callDataMap"]["consultedDevice"]), ("A1", &serde_json::json!("1002")));
        assert_eq!(page.app.dial, "");

        page.app.call_asked = None;
        page.app.on_call_event(&call_event("CallOriginatedEvent", "ConsCallInvoked", "A2", "A1", 2560000, "1001"));
        page.draw(0.1, vec![]);
        assert!(page.shows("Max Beispiel (1002)") && page.shows("Ruft an ..."), "{:?}", page.texts);
        assert!(page.texts.iter().any(|(text, _)| text.starts_with("Wartet: Erika Muster (1001)")));
        page.click("Beide verbinden");
        assert_eq!(asked_for(&mut requests), None, "it does not ring yet");
        page.app.on_call_event(&call_event("CallFailedEvent", "DestinationUnavailable", "A2", "A1", 4591616, "1002"));
        page.draw(0.1, vec![]);
        assert!(page.shows("Nicht erreichbar"));
        // Twice, but the server is asked once; and SIP, which would end everything, not at all.
        page.click("Auflegen");
        page.app.hang_up();
        assert_eq!(asked_for(&mut requests), Some(("A2".into(), "CancelConsulationCall".into())));
        assert!(asked_for(&mut requests).is_none() && page.commands.try_recv().is_err());
        page.app.on_call_event(&call_event("CallRetrievedEvent", "RetrieveInvoked", "A1", "A2", 2099200, "1001"));
        assert_eq!(written(&page.app), [("1002".to_string(), false)]);
        page.draw(0.1, vec![]);
        assert!(!page.shows("Beide verbinden"));
        page.app.call_asked = None;
        page.click("Auflegen");
        assert!(matches!(page.commands.try_recv(), Ok(Command::Hangup)));
    }

    #[test]
    fn an_agent_connects_the_two_others() {
        let (mut page, mut requests) = agent_page("consult");
        page.app.elsewhere = true;
        page.app.popup_corner = Some(Corner::BottomRight);
        assert!(page.app.popup_call().is_some_and(|content| content.peer == "Max Beispiel (1002)" && content.talk.unwrap().since.is_some()));
        page.click("Makeln");
        assert_eq!(asked_for(&mut requests), Some(("A1".into(), "AlternateCall".into())), "the one who waits");
        page.app.call_asked = None;
        page.app.on_call_event(&call_event("CallRetrievedEvent", "AlternateCallInvoked", "A1", "A2", 471680, "1001"));
        page.draw(0.1, vec![]);
        assert!(page.texts.iter().any(|(text, _)| text.starts_with("Wartet: Max Beispiel (1002)")), "{:?}", page.texts);
        assert!(page.app.popup_call().is_some_and(|content| content.peer == "Erika Muster (1001)"));
        page.click("Beide verbinden");
        assert_eq!(asked_for(&mut requests), Some(("A2".into(), "TransferCall".into())));
        for call in ["A1", "A2"] {
            page.app.on_call_event(&call_event("CallTransferredEvent", "TransferInvoked", call, "A1", 0, "1002"));
        }
        page.app.on_state(Snapshot { registered: true, ..Snapshot::default() }, &page.ctx);
        assert_eq!(written(&page.app), [("1002".to_string(), true), ("1001".to_string(), true)]);
        assert!(page.app.consulted.is_none() && page.app.call_asked.is_none() && page.commands.try_recv().is_err());
    }

    #[test]
    fn a_call_handed_over_while_it_rings_counts_as_forwarded() {
        // The server tells it before the call ends, or too late.
        for told in [true, false] {
            let (mut page, mut requests) = agent_page("call");
            page.app.on_call_event(&call_event("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001"));
            page.app.on_call_event(&call_event("CallOriginatedEvent", "ConsCallInvoked", "A2", "A1", 2560000, "1001"));
            page.app.on_call_event(&call_event("CallDeliveredEvent", "Delivered", "A2", "A1", 421920, "1002"));
            page.draw(0.1, vec![]);
            page.click("Beide verbinden");
            assert_eq!(asked_for(&mut requests), Some(("A2".into(), "TransferCall".into())));
            let events = ["A1", "A2"].map(|call| call_event("CallTransferredEvent", "TransferInvoked", call, "A1", 0, "1002"));
            if told {
                events.iter().for_each(|e| page.app.on_call_event(e));
            }
            page.app.on_state(Snapshot { registered: true, ..Snapshot::default() }, &page.ctx);
            if !told {
                events.iter().for_each(|e| page.app.on_call_event(e));
            }
            let mut written: Vec<_> = page.app.history.iter().map(|e| (number_of(&e.peer), e.answered, e.forwarded)).collect();
            written.sort();
            assert_eq!(written, [("1001".to_string(), true, false), ("1002".to_string(), false, true)], "told: {told}");
            assert_eq!(DayStats::of(&page.app.history, chrono::Local::now().date_naive()).unreached, 0);
            assert!(!page.app.handing_over);
        }
        // Without asking first; here, too, the end of the call may come before the last event.
        for told in [true, false] {
            let (mut page, mut requests) = agent_page("call");
            page.app.on_call_event(&call_event("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001"));
            page.app.dial = "10 02".into();
            page.draw(0.1, vec![]);
            page.draw(0.1, vec![]);
            page.click("Vermitteln");
            assert!(matches!(page.commands.try_recv(), Ok(Command::Transfer(number)) if number == "10 02"));
            page.app.on_call_event(&call_event("CallHeldEvent", "ConsHoldInvoked", "A1", "", 393216, "1001"));
            page.app.on_call_event(&call_event("CallOriginatedEvent", "ConsCallInvoked", "A2", "A1", 2560000, "1001"));
            page.app.on_call_event(&call_event("CallDeliveredEvent", "DivertedAlwaysTo", "A2", "A1", 421920, ""));
            if told {
                page.app.on_call_event(&call_event("CallTransferredEvent", "TransferInvoked", "A1", "A1", 0, ""));
            }
            page.app.on_state(Snapshot { registered: true, ..Snapshot::default() }, &page.ctx);
            let mut written: Vec<_> = page.app.history.iter().map(|e| (number_of(&e.peer), e.answered, e.forwarded)).collect();
            written.sort();
            assert_eq!(written, [("1001".to_string(), true, false), ("1002".to_string(), false, true)], "told: {told}");
            assert!(requests.try_recv().is_err());
        }
        // Given up while it rings, nobody was reached.
        let (mut page, _requests) = agent_page("call");
        page.app.on_call_event(&call_event("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001"));
        page.app.on_call_event(&call_event("CallOriginatedEvent", "ConsCallInvoked", "A2", "A1", 2560000, "1001"));
        page.app.on_call_event(&call_event("CallRetrievedEvent", "RetrieveInvoked", "A1", "A2", 2099200, "1001"));
        assert!(page.app.history.iter().all(|e| !e.answered && !e.forwarded) && page.app.history.len() == 1);
    }

    #[test]
    fn an_agent_keeps_the_partner_who_is_left() {
        let (mut page, _requests) = agent_page("consult");
        page.app.on_call_event(&call_event("CallClearedEvent", "Cleared", "A1", "", 0, "1001"));
        // SIP still takes it for the call with the first one.
        assert!(matches!(page.commands.try_recv(), Ok(Command::Partner(peer)) if peer == "Max Beispiel (1002)"));
        assert_eq!(written(&page.app), [("1001".to_string(), true)]);
        assert!(page.app.shown().is_some_and(|t| t.peer == "Max Beispiel (1002)" && !t.incoming && t.connected.is_some()));

        // The other way round the first one may have to be taken back.
        let (mut page, mut requests) = agent_page("consult");
        page.app.on_call_event(&call_event("CallClearedEvent", "Cleared", "A2", "", 0, "1002"));
        page.app.on_call_event(&call_event("CallHeldEvent", "ConsHoldInvoked", "A1", "", 4587520, "1001"));
        assert_eq!(written(&page.app), [("1002".to_string(), true)]);
        page.draw(0.1, vec![]);
        page.click("Fortsetzen");
        assert_eq!(asked_for(&mut requests), Some(("A1".into(), "Retrieve".into())));
        assert!(page.commands.try_recv().is_err());
    }

    #[test]
    fn a_new_call_leaves_nothing_of_an_earlier_one() {
        let (mut page, _requests) = agent_page("consult");
        page.app.state.call = None;
        page.app.on_call_event(&call_event("CallReceivedEvent", "NewCall", "A5", "", 0, "1003"));
        assert!(page.app.lines.consultation().is_none() && page.app.lines.single().is_some_and(|l| l.number == "1003"));
    }

    #[test]
    fn only_agents_are_offered_the_consultation() {
        let mut page = PhonePage::new("call");
        page.app.number = Some("1000".into());
        page.app.on_call_event(&call_event("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001"));
        page.app.dial = "1002".into();
        page.draw(0.1, vec![]);
        page.draw(0.1, vec![]);
        assert!(!page.app.lines.can_consult() && !page.shows("Rückfrage") && page.shows("Vermitteln an 1002"));
        // The other phones of an agent have their own calls.
        let (mut page, _requests) = agent_page("call");
        page.app.number = Some("1009".into());
        page.app.on_call_event(&call_event("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001"));
        assert!(!page.app.lines.can_consult());
    }

    #[test]
    fn each_of_two_calls_is_timed_and_written_down_by_itself() {
        let mut page = PhonePage::new("phone");
        assert!(page.app.store.is_none() && !page.app.store_usable, "a test must not write into the real history");
        page.app.history.clear();
        let call = |id, peer: &str, incoming, phase| Some(CallSnapshot { id, peer: peer.into(), queue: None, incoming, phase, muted: false, codec: None, levels: None });
        let (app, ctx) = (&mut page.app, page.ctx.clone());
        let mut state = |call, other| app.on_state(Snapshot { registered: true, call, other }, &ctx);
        state(call(1, "1001", true, CallPhase::Active), None);
        let first = call(1, "1001", true, CallPhase::Held);
        state(first.clone(), None);
        // The second one takes the place of the first on the screen, not in the history.
        state(call(2, "1002", false, CallPhase::Dialing), first.clone());
        assert!(page.app.history.is_empty());
        assert!(page.app.shown().is_some_and(|t| t.peer == "1002" && t.connected.is_none()));
        // Nobody answers it; the first one is shown again with the time it had.
        let since = page.app.tracked[0].connected;
        page.app.on_state(Snapshot { registered: true, call: first, other: None }, &page.ctx);
        assert!(page.app.shown().is_some_and(|t| t.peer == "1001" && since.is_some() && t.connected == since));
        page.app.on_state(Snapshot { registered: true, ..Snapshot::default() }, &page.ctx);
        let written: Vec<_> = page.app.history.iter().map(|e| (e.peer.as_str(), e.incoming, e.answered)).collect();
        assert_eq!(written, [("1002", false, false), ("1001", true, true)]);
        assert!(page.app.tracked.is_empty());
    }

    #[test]
    fn a_call_raises_the_window_only_without_the_popup() {
        for (corner, raised) in [(Some(Corner::TopLeft), false), (None, true)] {
            let mut page = PhonePage::new("phone");
            page.app.popup_corner = corner;
            page.app.page = super::Page::History;
            let call = CallSnapshot { id: 1, peer: "1001".into(), queue: None, incoming: true, phase: CallPhase::Incoming, muted: false, codec: None, levels: None };
            let state = Snapshot { registered: true, call: Some(call), ..Snapshot::default() };
            let (app, ctx) = (&mut page.app, page.ctx.clone());
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.on_state(state.clone(), ui.ctx()));
            output.textures_delta.clear();
            let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
            assert_eq!(commands.contains(&egui::ViewportCommand::Focus), raised);
            assert_eq!(commands.contains(&egui::ViewportCommand::Minimized(false)), raised);
            // Either way the taskbar points to it, and it shows the call when it is opened.
            assert!(commands.iter().any(|command| matches!(command, egui::ViewportCommand::RequestUserAttention(_))));
            assert!(page.app.page == super::Page::Phone);
        }
    }

    #[test]
    fn the_dog_stays_as_it_is_when_a_call_rings() {
        let mut shown = 0;
        for (variant, name) in [("bark", "Erika Muster"), ("queue", "Erika Muster-Beispielhausen, Vertrieb und Kundendienst")] {
            for height in (600..=720).step_by(8) {
                let mut page = PhonePage::new(variant);
                page.app.widget_below_pad = Widget::Dog;
                let mut call = page.app.state.call.take();
                call.as_mut().unwrap().peer = format!("{name} (1001)");
                // How large a dot of the dog is and where its last ones are: nothing else is drawn in
                // dots.
                let dog = |page: &mut PhonePage, line: String| {
                    page.app.status_line = line;
                    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, height as f32));
                    let mut found = None;
                    for _ in 0..2 {
                        let input = egui::RawInput { screen_rect: Some(screen), focused: true, ..Default::default() };
                        let mut output = page.ctx.run_ui(input, |ui| page.app.main_screen(ui));
                        output.textures_delta.clear();
                        let mut dots = output.shapes.iter().filter_map(|clipped| if let egui::Shape::Mesh(mesh) = &clipped.shape { Some(mesh) } else { None });
                        found = dots.next_back().map(|mesh| (mesh.vertices[2].pos.y - mesh.vertices[0].pos.y, mesh.calc_bounds().bottom()));
                    }
                    found
                };
                let before = dog(&mut page, tr!("Bereit.", "Ready.").into());
                page.app.state.call = call;
                let rung = dog(&mut page, trf!("Eingehender Anruf von {name} (1001).", "Incoming call from {name} (1001)."));
                assert_eq!(rung, before, "{variant} in {height} points");
                shown += i32::from(before.is_some());
            }
        }
        assert!((8..30).contains(&shown), "it is to be seen in high windows only: {shown}");
    }

    #[test]
    fn clicks_in_the_popup_reach_the_call() {
        let mut page = PhonePage::new("incoming");
        for (choice, answers) in [(popup::Choice::Answer, true), (popup::Choice::Decline, false)] {
            *page.app.popup_clicked.lock().unwrap() = Some(choice);
            page.app.update_popup(&page.ctx);
            let sent = page.commands.try_recv().expect("a command");
            assert_eq!((matches!(sent, Command::Answer), matches!(sent, Command::Hangup)), (answers, !answers));
            page.app.update_popup(&page.ctx);
            assert!(page.commands.try_recv().is_err(), "a click counts once");
        }
        // During the call. The second click of a double click on "answer" does not mute, and
        // one to decline comes too late to hang up.
        let mut page = PhonePage::new("call");
        for choice in [popup::Choice::Mute(true), popup::Choice::Decline, popup::Choice::Answer] {
            *page.app.popup_clicked.lock().unwrap() = Some(choice);
            page.app.update_popup(&page.ctx);
            assert!(page.commands.try_recv().is_err(), "{choice:?}");
        }
        page.app.tracked[0].connected = Instant::now().checked_sub(Duration::from_secs(5));
        *page.app.popup_clicked.lock().unwrap() = Some(popup::Choice::Mute(true));
        page.app.update_popup(&page.ctx);
        assert!(matches!(page.commands.try_recv(), Ok(Command::Mute(true))));
        *page.app.popup_clicked.lock().unwrap() = Some(popup::Choice::HangUp);
        page.app.update_popup(&page.ctx);
        assert!(matches!(page.commands.try_recv(), Ok(Command::Hangup)));
        // Closing leaves the call alone; the next one is shown again.
        *page.app.popup_clicked.lock().unwrap() = Some(popup::Choice::Close);
        page.app.update_popup(&page.ctx);
        page.app.elsewhere = true;
        assert!(page.commands.try_recv().is_err() && page.app.popup_call().is_none());
        let next = page.app.state.clone();
        page.app.tracked.clear();
        page.app.state.call = None;
        page.app.on_state(next, &page.ctx);
        assert!(page.app.popup_call().is_some());
    }

    #[test]
    fn typed_digits_go_to_the_number() {
        let mut page = PhonePage::new("phone");
        page.type_text("1");
        page.type_text("002");
        assert_eq!(page.app.dial, "1002");
        assert!(page.shows("Max Beispiel"));
        // With the focus in the field every digit still arrives once.
        page.click("1002");
        page.type_text("5");
        assert_eq!(page.app.dial.len(), 5);
        page.type_text("+");
        assert_eq!(page.app.dial.matches('+').count(), 1);
        // The other characters of a number work as well, letters do not.
        let mut page = PhonePage::new("phone");
        page.type_text("+49x*#");
        assert_eq!(page.app.dial, "+49*#");
        // During a call they are tones; there is none for a +.
        let mut page = PhonePage::new("call");
        page.type_text("+");
        assert!(page.commands.try_recv().is_err());
        page.type_text("7");
        assert!(matches!(page.commands.try_recv(), Ok(Command::Dtmf(digit)) if digit == "7"));
        assert_eq!(page.app.dial, "");
    }

    #[test]
    fn pad_decimal_pressed_twice_empties_the_number() {
        use egui::Key;
        // The events of a key as the window sends them.
        let press = |page: &mut PhonePage, key: Key, physical_key: Option<Key>, text: &str, wait: f64| {
            let event = |pressed| egui::Event::Key { key, physical_key, pressed, repeat: false, modifiers: Default::default() };
            page.draw(wait, vec![event(true), egui::Event::Text(text.into())]);
            page.draw(0.02, vec![event(false)]);
        };
        let typed = || {
            let mut page = PhonePage::new("phone");
            page.type_text("1002");
            page
        };
        for (key, text) in [(Key::Comma, ","), (Key::Period, ".")] {
            let mut page = typed();
            press(&mut page, key, None, text, 0.1);
            assert_eq!(page.app.dial, "1002", "once does nothing");
            press(&mut page, key, None, text, 0.2);
            assert_eq!(page.app.dial, "");
            // Also with the focus in the field, which takes the characters first.
            let mut page = typed();
            page.click("1002");
            press(&mut page, key, None, text, 0.1);
            press(&mut page, key, None, text, 0.2);
            assert_eq!(page.app.dial, "");
            page.type_text("7");
            assert_eq!(page.app.dial, "7");
        }
        let mut page = typed();
        press(&mut page, Key::Comma, None, ",", 0.1);
        press(&mut page, Key::Comma, None, ",", 0.8);
        assert_eq!(page.app.dial, "1002", "too slow");
        let mut page = typed();
        press(&mut page, Key::Comma, None, ",", 0.1);
        press(&mut page, Key::Num3, Some(Key::Num3), "3", 0.1);
        press(&mut page, Key::Comma, None, ",", 0.1);
        assert_eq!(page.app.dial, "10023", "another key between");
        let mut page = typed();
        press(&mut page, Key::Comma, Some(Key::Comma), ",", 0.1);
        press(&mut page, Key::Comma, Some(Key::Comma), ",", 0.1);
        assert_eq!(page.app.dial, "1002", "the comma next to the letters");
        // Held down it repeats, which is not a second press.
        let mut page = typed();
        let held = || vec![egui::Event::Key { key: Key::Comma, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }];
        for _ in 0..5 {
            page.draw(0.05, held());
        }
        assert_eq!(page.app.dial, "1002", "held down");
    }

    #[test]
    fn filters_the_contacts_who_are_available() {
        let ctx = egui::Context::default();
        let mut app = App::empty(&eframe::CreationContext::_new_kittest(ctx.clone()));
        app.enter_demo("contacts");
        let (tx, mut watch_changed) = mpsc::unbounded_channel();
        app.watch_signal = Some(tx);
        let mut time = 0.0;
        let mut pointer = egui::Pos2::ZERO;
        // Draws the page `seconds` later, after a click on this text if there is one.
        let mut draw = |app: &mut App, seconds: f64, click: &str| {
            let mut shown = Vec::new();
            for step in 0..5 {
                time += if step == 0 { seconds } else { 0.01 };
                let button = |pressed| egui::Event::PointerButton { pos: pointer, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
                let events = match step {
                    2 if !click.is_empty() => vec![egui::Event::PointerMoved(pointer), button(true)],
                    3 if !click.is_empty() => vec![button(false)],
                    _ => vec![],
                };
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(340.0, 590.0));
                let input = egui::RawInput { screen_rect: Some(screen), time: Some(time), events, focused: true, ..Default::default() };
                let mut output = ctx.run_ui(input, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| app.contacts_page(ui));
                });
                output.textures_delta.clear();
                shown = texts(&output);
                if step == 1 && !click.is_empty() {
                    pointer = shown.iter().find(|(text, _)| text == click).unwrap_or_else(|| panic!("{click:?} is not shown")).1;
                }
            }
            shown.into_iter().map(|(text, _)| text).collect::<Vec<_>>()
        };
        let has = |shown: &[String], text: &str| shown.iter().any(|t| t == text);

        let all = draw(&mut app, 0.1, "");
        assert!(has(&all, "Erika Muster") && has(&all, "Max Beispiel") && has(&all, "Jonas Weber"));
        // One is in a call, one is away, of one nothing is known.
        let filtered = draw(&mut app, 0.1, ICON_FILTER_ALT.codepoint);
        assert!(app.only_available && has(&filtered, "Erika Muster"));
        assert!(!has(&filtered, "Max Beispiel") && !has(&filtered, "Anna Schmidt") && !has(&filtered, "Jonas Weber"));
        assert_eq!(app.watchlist.lock().unwrap().len(), 4, "the hidden ones are watched too");
        // The list follows the status.
        let idle = app.contact_presence["c1@demo"].clone();
        app.contact_presence.insert("c4@demo".into(), idle.clone());
        app.contact_presence.remove("c1@demo");
        let filtered = draw(&mut app, 0.1, "");
        assert!(has(&filtered, "Jonas Weber") && !has(&filtered, "Erika Muster"));
        // A search finds everybody, also in the external address books, and a click on the
        // button changes nothing meanwhile.
        app.phone_book = vec![Contact { id: "carddav:1".into(), ..contact("Erika", "Extern", "5") }];
        app.contact_search = "erika".into();
        for click in ["", ICON_FILTER_ALT.codepoint] {
            let found = draw(&mut app, 0.1, click);
            assert!(has(&found, "Erika Muster") && has(&found, "Erika Extern") && !has(&found, "Jonas Weber"));
        }
        // Afterwards the filter is back and asks for the status of all of them again.
        app.contact_search = " ".into();
        let filtered = draw(&mut app, 60.0, "");
        assert!(app.only_available && has(&filtered, "Jonas Weber") && !has(&filtered, "Erika Muster") && !has(&filtered, "Erika Extern"));
        assert_eq!((app.available_scan.progress(), app.watchlist.lock().unwrap().len()), (Some((0, 4)), 4));
        app.contact_search.clear();
        // The user's own contacts are not filtered, and the button does nothing there.
        let own = draw(&mut app, 0.1, tr!("Eigene", "Own"));
        assert!(has(&own, "Petra Klein"));
        assert!(has(&draw(&mut app, 0.1, ICON_FILTER_ALT.codepoint), "Petra Klein") && app.only_available);
        draw(&mut app, 0.1, tr!("Firma", "Company"));
        assert!(has(&draw(&mut app, 0.1, ICON_FILTER_ALT.codepoint), "Max Beispiel") && !app.only_available, "off again");

        // Of a large directory the server is asked part by part; the last one is found as well.
        let people = (0..1000).map(|i| Contact { id: format!("p{i}"), presence_id: Some(format!("P{i}@demo")), ..contact(&format!("Person{i:04}"), "", "1") });
        app.set_contacts(people.collect());
        app.contact_presence.clear();
        while watch_changed.try_recv().is_ok() {}
        let mut filtered = draw(&mut app, 0.1, ICON_FILTER_ALT.codepoint);
        assert!(has(&filtered, &trf!("Status wird abgefragt ... {} von {}", "Asking for the status ... {} of {}", 0, 1000)));
        for _ in 0..5 {
            // What the server answers: two of them are there.
            if watch_changed.try_recv().is_ok() {
                for id in app.watchlist.lock().unwrap().iter().map(|id| id.to_lowercase()) {
                    let there = id == "p3@demo" || id == "p999@demo";
                    app.contact_presence.insert(id, if there { idle.clone() } else { Presence::default() });
                }
            }
            filtered = draw(&mut app, 2.0, "");
        }
        assert!(has(&filtered, "Person0003") && has(&filtered, "Person0999") && !has(&filtered, "Person0004"));
        assert_eq!(app.available_scan.progress(), None);
    }

    #[test]
    fn shows_the_picture_of_the_caller() {
        let page = PhonePage::new("incoming");
        let (mut app, ctx) = (page.app, page.ctx);
        let photo = |app: &mut App, peer: &str| {
            app.state.call.as_mut().unwrap().peer = peer.into();
            app.update_popup(&ctx);
            app.popup_call().unwrap().photo
        };
        let erika = photo(&mut app, "Erika Muster (1001)");
        assert!(erika.is_some());
        // The number alone tells who it is, in any way of writing it.
        assert_eq!(photo(&mut app, "00491701234567"), erika);
        assert_eq!(photo(&mut app, "1002"), None, "has no picture");
        assert_eq!(photo(&mut app, "0301112223"), None, "unknown");
        // A number two contacts share goes with the one whose name is shown.
        let picture = Some("demo".to_string());
        let shared = |first: &str, last: &str, picture: &Option<String>| Contact { id: "c1".into(), picture: picture.clone(), ..contact(first, last, "77") };
        app.set_contacts(vec![shared("Anna", "A", &picture), shared("Berta", "B", &None)]);
        assert_eq!((app.named("77").as_str(), photo(&mut app, "77")), ("Berta B (77)", None));
        app.set_contacts(vec![shared("Anna", "A", &None), shared("Berta", "B", &picture)]);
        assert!(photo(&mut app, "77").is_some());
    }

    #[test]
    fn sorts_contacts_by_the_part_shown_first() {
        let mut list = vec![contact("Zoe", "Adler", "1"), contact("anna", "Zimmer", "2"), contact("Anna", "Berg", "3")];
        let order = |l: &[Contact]| l.iter().map(|c| c.phones[0].number.clone()).collect::<String>();
        sort_contacts(&mut list, false);
        assert_eq!(order(&list), "321");
        sort_contacts(&mut list, true);
        assert_eq!(order(&list), "132");
    }

    /// The codecs in use keep their order, the others follow; doubles and unknown names are
    /// dropped, and with none left the default list applies.
    #[test]
    fn orders_codec_rows() {
        let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let rows = codec_rows(&names(&["opus", "pcmu", "G729", "PCMU"]));
        assert_eq!(rows, vec![(AudioCodec::Opus, true), (AudioCodec::G711(Law::Mu), true), (AudioCodec::G722, false), (AudioCodec::G711(Law::A), false)]);
        assert_eq!(codec_rows(&names(&["G729"])), codec_rows(&AudioCodec::default_names()));
        assert_eq!(codec_rows(&AudioCodec::default_names()).last(), Some(&(AudioCodec::Opus, false)));
    }

    #[test]
    fn builds_initials() {
        assert_eq!(initials("Erika Muster"), "EM");
        assert_eq!(initials("Erika von Muster"), "EM");
        assert_eq!(initials("e.muster@example.org"), "EM");
        assert_eq!(initials("Muster, Erika"), "ME");
        assert_eq!(initials("erika"), "E");
        assert_eq!(initials("Änne Österle"), "ÄÖ");
        assert_eq!(initials("  "), "?");
    }

    #[test]
    fn sums_up_the_calls_of_a_day() {
        use chrono::TimeZone;
        let at = |day, hour| chrono::Local.with_ymd_and_hms(2026, 11, day, hour, 0, 0).unwrap();
        let entry = |peer: &str, incoming, answered, started, secs| HistoryEntry { peer: peer.into(), incoming, answered, forwarded: false, started, duration: answered.then(|| Duration::from_secs(secs)) };
        let history = vec![
            entry("Erika Muster (1001)", true, true, at(28, 9), 3000),
            entry("1002", true, false, at(28, 23), 0),
            entry("Erika Muster (1001)", true, true, at(29, 8), 600),
            entry("1001", false, true, at(29, 9), 125),
            entry("+49 170 1234567", false, true, at(29, 10), 30),
            entry("0170 1234567", true, false, at(29, 11), 0),
            entry("1003", false, false, at(29, 12), 0),
            entry("1003", false, false, at(29, 13), 0),
        ];
        let today = DayStats::of(&history, at(29, 0).date_naive());
        assert_eq!(today, DayStats { talked: Duration::from_secs(755), missed: 1, unreached: 2, people: 2 });
        assert_eq!(DayStats::of(&history, at(28, 0).date_naive()), DayStats { talked: Duration::from_secs(3000), missed: 1, unreached: 0, people: 1 });
        assert_eq!(DayStats::of(&history, at(30, 0).date_naive()), DayStats::default());
    }

    #[test]
    fn address_book_form_makes_a_book() {
        let mut form = BookForm::default();
        assert!(!form.complete());
        form.url = "http://dav.example.org/".into();
        assert!(!form.complete(), "only TLS");
        form.url = " https://dav.example.org:8443/books/ ".into();
        form.password = "left over".into();
        assert!(form.complete());
        let book = form.book();
        // Named after the server if the user gave no name; no password without a user.
        assert_eq!((book.name.as_str(), book.url.as_str(), book.kind.as_str(), book.login()), ("dav.example.org", "https://dav.example.org:8443/books/", "carddav", None));
        form.name = " Kunden ".into();
        form.user = " bob ".into();
        let again = form.book();
        assert_eq!((again.name.as_str(), again.login()), ("Kunden", Some(("bob", "left over"))));
        assert_ne!(book.id, again.id);
        assert_eq!(BookForm::edit(&again).book().login(), again.login());
    }

    #[test]
    fn address_book_form_completes_a_domain() {
        let address = |url: &str| BookForm { url: url.into(), ..BookForm::default() }.address();
        let full = |url: &str| Some(url.to_string());
        assert_eq!(address(" dav.example.org "), full("https://dav.example.org/.well-known/carddav"));
        assert_eq!(address("dav.example.org/"), full("https://dav.example.org/.well-known/carddav"));
        assert_eq!(address("dav.example.org:8443"), full("https://dav.example.org:8443/.well-known/carddav"));
        // A path stays as it is, and so does an address that is complete.
        assert_eq!(address("dav.example.org/books/"), full("https://dav.example.org/books/"));
        assert_eq!(address("https://dav.example.org"), full("https://dav.example.org"));
        for none in ["", "  ", "https://", "http://dav.example.org", "ftp://dav.example.org", "/books", ":8443", "bob@example.org", "my server"] {
            assert_eq!(address(none), None, "{none:?}");
        }
        // The form shows the full address when the book is edited; the name is the domain.
        let book = BookForm { url: "dav.example.org".into(), ..BookForm::default() }.book();
        assert_eq!((book.name.as_str(), BookForm::edit(&book).url.as_str()), ("dav.example.org", "https://dav.example.org/.well-known/carddav"));
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_duration(Duration::from_secs(5)), "00:05");
        assert_eq!(format_duration(Duration::from_secs(725)), "12:05");
        assert_eq!(format_duration(Duration::from_secs(3725)), "1:02:05");
    }

    #[test]
    fn extracts_number_for_redial() {
        assert_eq!(number_of("E.Muster (1014)"), "1014");
        assert_eq!(number_of("1027"), "1027");
        assert_eq!(number_of("Odd ) ( name"), "Odd ) ( name");
    }
}
