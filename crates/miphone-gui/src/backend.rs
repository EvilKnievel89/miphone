//! What runs in the background while the user is signed in, and what it tells the window.
//!
//! The tasks here talk to the MiCollab server and run the user agent; each message they send is
//! a [`Backend`], which `App::poll_backend` takes up.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc as std_mpsc, Arc};
use std::time::{Duration, Instant};

use eframe::egui;
use miphone::config::{MicollabConfig, SipConfig};
use miphone::media::{AudioCodec, AudioSettings};
use miphone::micollab::{self, Contact, Status};
use miphone::ua::{self, Command, End, Event, Snapshot};
use miphone::wsp::{self, Presence, ServerEvent, Watchlist};
use miphone::{cti, provision, tr, trf};
use tokio::sync::mpsc;

use crate::devices::SharedCodecs;
use crate::{console, numbers, pictures, statuses, App, VERBOSE};

/// Messages from the background session to the window.
pub enum Backend {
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

/// One of the user's contact groups with the ids of its members.
#[derive(Debug, Clone, PartialEq)]
pub struct ContactGroup {
    pub name: String,
    pub members: Vec<String>,
}

/// The window's connections into the background tasks that talk to the MiCollab server.
pub struct ServerLinks {
    /// Changes of the user's own status.
    pub choices: mpsc::Receiver<OwnChange>,
    /// Where calls go in the statuses, asked for or changed by the user.
    pub status_settings: mpsc::Receiver<statuses::Request>,
    /// The user's numbers, asked for or changed by the user.
    pub own_numbers: mpsc::Receiver<numbers::Request>,
    /// What the telephone system is asked to do with a call.
    pub call_requests: mpsc::Receiver<cti::Request>,
    /// Contacts whose presence is shown, and the signal that the list changed.
    pub watchlist: Watchlist,
    pub watch_changed: mpsc::UnboundedReceiver<()>,
    /// What the encrypted cache already holds: the sync marker and whether there are contacts.
    pub directory_since: serde_json::Value,
    pub have_directory: bool,
    /// Asks for another directory sync.
    pub refresh_directory: mpsc::Receiver<()>,
    /// Contacts whose picture is to be loaded, with the link to it.
    pub pictures: mpsc::UnboundedReceiver<(String, String)>,
}

/// What the user changes about their own status.
pub enum OwnChange {
    /// Another status, by its id.
    Status(serde_json::Value),
    /// The personal message; empty to delete it.
    Message(String),
}

/// Sends a message to the window and wakes it up.
#[derive(Clone)]
pub struct Notifier {
    pub tx: std_mpsc::Sender<Backend>,
    pub ctx: egui::Context,
}

impl Notifier {
    pub fn send(&self, msg: Backend) {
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
pub async fn session(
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
pub async fn connect_again(cmds: &mut mpsc::Receiver<Command>) -> bool {
    loop {
        match cmds.recv().await {
            Some(Command::Connect) => return true,
            Some(Command::Quit) | None => return false,
            Some(_) => {} // nothing else can be done without a connection
        }
    }
}

/// What the user is told while the phone is disconnected.
pub fn offline_text(end: End) -> &'static str {
    match end {
        End::Evicted => tr!("Das Telefon wurde vom Server getrennt, vermutlich durch die Anmeldung eines anderen Clients.", "The server disconnected the phone, probably because another client signed in."),
        End::Disconnected | End::Quit => tr!("Das Telefon ist getrennt.", "The phone is disconnected."),
    }
}

impl App {
    pub fn poll_backend(&mut self, ctx: &egui::Context) {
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
}
