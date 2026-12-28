//! Signing in, with the account or with a link from the mail, and signing out.

use std::sync::atomic::Ordering;
use std::sync::mpsc as std_mpsc;

use eframe::egui;
use miphone::store::Store;
use miphone::ua::{Command, Snapshot};
use miphone::{provision, tr};
use tokio::sync::mpsc;

use crate::backend::{session, Backend, Notifier, ServerLinks};
use crate::contacts::ContactTab;
use crate::{pictures, theme, App, Page, VERBOSE};

#[derive(Default)]
pub struct LoginForm {
    pub server: String,
    pub user: String,
    pub password: String,
    /// Keep the password (encrypted) and log in automatically at the next start.
    pub stay_logged_in: bool,
    /// The access to the profile, if the account was set up by link.
    pub deployment: Option<provision::ConfigAccess>,
    /// The window for signing in with a link, while it is open.
    pub link: Option<LinkForm>,
    /// Extension to use if the account has several; asked for when needed.
    pub number: Option<String>,
    /// The user's choice between teleworker and PBX account; `None` follows the profile.
    pub teleworker: Option<bool>,
    /// Extensions to choose from, while the question is open.
    pub number_choices: Vec<provision::Choice>,
    pub error: Option<String>,
    /// A neutral message, e.g. after resetting.
    pub notice: Option<String>,
    /// The user clicked "Zurücksetzen" and is asked to confirm.
    pub confirm_reset: bool,
    pub busy: bool,
}

/// The window for signing in with the deployment link from the mail.
#[derive(Default)]
pub struct LinkForm {
    text: String,
    /// What was entered is no such link.
    invalid: bool,
}

/// The choice to sign in automatically at the next start.
fn stay_logged_in(ui: &mut egui::Ui, choice: &mut bool) {
    ui.checkbox(choice, tr!("Angemeldet bleiben", "Stay signed in"))
        .on_hover_text(tr!("Speichert das Kennwort verschlüsselt für dieses Benutzerkonto und meldet beim nächsten Start automatisch an.", "Stores the password encrypted for this user account and signs in automatically at the next start."));
}

impl App {
    pub fn start_login(&mut self, ctx: &egui::Context) {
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

    pub fn logout(&mut self) {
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

    pub fn login_screen(&mut self, ui: &mut egui::Ui) {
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
    pub fn link_window(&mut self, ctx: &egui::Context) {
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

    pub fn connecting_text(teleworker: bool) -> &'static str {
        if teleworker {
            tr!("Verbinde als Teleworker mit dem Telefonserver ...", "Connecting to the phone server as teleworker ...")
        } else {
            tr!("Verbinde direkt mit der Telefonanlage ...", "Connecting directly to the PBX ...")
        }
    }

    /// Signs the softphone off and registers it with the other SIP account of the profile.
    pub fn set_teleworker(&mut self, teleworker: bool) {
        self.teleworker = teleworker;
        self.login.teleworker = Some(teleworker);
        self.persist();
        self.switch_account.store(true, Ordering::SeqCst);
        self.send(Command::Quit);
        self.status_line = tr!("Wechsle das Telefonkonto ...", "Switching the phone account ...").into();
    }
}
