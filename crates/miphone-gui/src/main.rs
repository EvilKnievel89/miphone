//! Graphical front end for the softphone, built with egui.
//!
//! The window only draws state and sends commands; provisioning, SIP and audio run on a
//! tokio runtime in the background and report back through a channel.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod available;
mod backend;
mod books;
mod calls;
mod cat;
mod contacts;
mod demo;
mod devices;
mod dial;
mod dog;
mod history;
mod levels;
mod login;
mod mark;
mod message;
mod numbers;
mod own_status;
mod pet;
mod pictures;
mod place;
mod popup;
mod saved;
mod settings;
mod statuses;
mod team;
mod theme;
mod updates;
mod widgets;
mod window;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc as std_mpsc, Arc};
use std::time::{Duration, Instant};

use eframe::egui;
use eframe::egui_wgpu::WgpuSetup;
use eframe::wgpu::Backends;
use egui_material_icons::icons::{ICON_CALL, ICON_GROUPS, ICON_HISTORY, ICON_LOGOUT, ICON_PEOPLE, ICON_SETTINGS};
use egui_material_icons::MaterialIcon;
use miphone::busylight::Busylight;
use miphone::headset::{self, Button, Headset};
use miphone::media::{self, AudioCodec, AudioSettings};
use miphone::micollab::{Contact, Status};
use miphone::ringtone::{Ringer, Tone};
use miphone::store::{AddressBook, CxLogin, Store, WindowPlace};
use miphone::ua::{Command, End, Snapshot};
use miphone::wsp::{Presence, Watchlist};
use miphone::{cti, lang, tr, update};
use tokio::sync::mpsc;

use crate::backend::{Backend, ContactGroup, OwnChange};
use crate::books::{BookForm, BookResult, BookState};
use crate::calls::Tracked;
use crate::contacts::{ContactForm, ContactTab};
use crate::devices::{codec_rows, DEFAULT_RING_VOLUME, SharedCodecs};
use crate::dial::Suggestion;
use crate::history::HistoryEntry;
use crate::login::LoginForm;
use crate::popup::Corner;
use crate::saved::theme_from_name;
use crate::theme::Palette;
use crate::updates::{UpdateMessage, UpdateState};
use crate::widgets::Widget;
use crate::window::{title_bar, window_edges, window_icon};

/// The debug build has a console window: there it shows the SIP traffic, the provisioning
/// and every status message, like `miphone --verbose`.
const VERBOSE: bool = cfg!(debug_assertions);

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Phone,
    Contacts,
    History,
    /// The agents of the user's agent groups; only with a login at the contact center.
    Team,
    Settings,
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
