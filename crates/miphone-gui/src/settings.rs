//! The page with the settings: an overview of the sections with what is set in each, and a
//! page for each section.

use std::time::Instant;

use eframe::egui;
use egui_material_icons::icons::{
    ICON_ARROW_BACK, ICON_ARROW_DOWNWARD, ICON_ARROW_UPWARD, ICON_CHEVRON_RIGHT, ICON_CONTACTS, ICON_HEADSET_MIC, ICON_LAN, ICON_NOTIFICATIONS_ACTIVE, ICON_PHONE_FORWARDED, ICON_REFRESH, ICON_SUPPORT_AGENT, ICON_TUNE,
};
use egui_material_icons::{icon_text, MaterialIcon};
use miphone::media::{self, AudioCodec, Law};
use miphone::ringtone::{self, Tone};
use miphone::store::CxLogin;
use miphone::{headset, update};
use miphone::{tr, trf};

use crate::mark;
use crate::popup::{self, Corner};
use crate::theme::{self, Palette};
use crate::contacts::sort_contacts;
use crate::updates::UpdateState;
use crate::{agent, App, Page};

/// A page of the settings, in the order of the overview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    /// The ringtone and the popup.
    Ringing,
    Audio,
    /// Where calls go: the statuses and the user's numbers.
    Reach,
    Contacts,
    ContactCenter,
    /// Teleworker and codecs.
    Connection,
    General,
}

impl Section {
    const ALL: [Section; 7] = [Section::Ringing, Section::Audio, Section::Reach, Section::Contacts, Section::ContactCenter, Section::Connection, Section::General];

    fn title(self) -> &'static str {
        match self {
            Section::Ringing => tr!("Klingeln und Popup", "Ringing and popup"),
            Section::Audio => tr!("Audio und Geräte", "Audio and devices"),
            Section::Reach => tr!("Status und Nummern", "Status and numbers"),
            Section::Contacts => tr!("Kontakte", "Contacts"),
            Section::ContactCenter => tr!("Contact Center (CX)", "Contact center (CX)"),
            Section::Connection => tr!("Verbindung", "Connection"),
            Section::General => tr!("Allgemein", "General"),
        }
    }

    fn icon(self) -> MaterialIcon {
        match self {
            Section::Ringing => ICON_NOTIFICATIONS_ACTIVE,
            Section::Audio => ICON_HEADSET_MIC,
            Section::Reach => ICON_PHONE_FORWARDED,
            Section::Contacts => ICON_CONTACTS,
            Section::ContactCenter => ICON_SUPPORT_AGENT,
            Section::Connection => ICON_LAN,
            Section::General => ICON_TUNE,
        }
    }
}

/// What the page shows.
#[derive(Debug, Default)]
pub struct View {
    /// The section on the screen; without one it is the overview.
    pub section: Option<Section>,
    /// In the last picture there was something else for the Esc key to close or leave.
    esc_taken: bool,
}

/// How the device is called that the system gives when none is chosen.
fn default_device() -> &'static str {
    tr!("Standardgerät", "Default device")
}

fn refresh_devices_text() -> &'static str {
    tr!("Geräteliste aktualisieren", "Refresh the device list")
}

/// Height of a line of the overview.
const ROW_HEIGHT: f32 = 48.0;

/// Where the source of this program is, whoever built it.
const MIPHONE_PAGE: &str = "https://github.com/EvilKnievel89/miphone";

/// The program that drives the presence light.
const BUSYLIGHT_PAGE: &str = "https://github.com/EvilKnievel89/RustyBusylight";

/// A line of the overview: the name of the section and below it how things are set.
fn section_row(ui: &mut egui::Ui, section: Section, state: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_HEIGHT), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}: {state}", section.title())));
    let palette = Palette::of(ui);
    let marked = response.hovered() || response.has_focus();
    let (fill, border) = if marked { (palette.surface_hovered, palette.accent.gamma_multiply(0.6)) } else { (palette.surface, palette.border) };
    ui.painter().rect(rect, theme::RADIUS, fill, egui::Stroke::new(1.0, border), egui::StrokeKind::Inside);
    theme::icon_at(ui, egui::pos2(rect.left() + 24.0, rect.center().y), section.icon(), 20.0, if marked { palette.accent } else { palette.soft });
    theme::icon_at(ui, egui::pos2(rect.right() - 16.0, rect.center().y), ICON_CHEVRON_RIGHT, 18.0, palette.muted);
    let text = egui::Rect::from_min_max(egui::pos2(rect.left() + 48.0, rect.top() + 7.0), egui::pos2(rect.right() - 30.0, rect.bottom() - 6.0));
    // Not a scope: the next line would start where the text of this one ends.
    let mut lines = ui.new_child(egui::UiBuilder::new().max_rect(text));
    lines.spacing_mut().item_spacing.y = 2.0;
    lines.add(egui::Label::new(theme::bold(section.title())).truncate().selectable(false));
    lines.add(egui::Label::new(egui::RichText::new(state).small().color(palette.muted)).truncate().selectable(false));
    response
}

/// How a codec is shown in the settings: its usual name and what it is.
fn codec_text(codec: AudioCodec) -> (&'static str, &'static str) {
    match codec {
        AudioCodec::G722 => ("G.722", tr!("HD-Sprache (16 kHz), im deutschen Festnetz verbreitet", "HD voice (16 kHz), common in German fixed networks")),
        AudioCodec::G711(Law::A) => ("G.711 A-law (PCMA)", tr!("Standard in Europa (8 kHz)", "The standard in Europe (8 kHz)")),
        AudioCodec::G711(Law::Mu) => ("G.711 µ-law (PCMU)", tr!("Standard in Nordamerika und Japan (8 kHz)", "The standard in North America and Japan (8 kHz)")),
        AudioCodec::Opus => ("Opus", tr!("HD-Sprache, robust bei schlechtem Netz; vor allem innerhalb der Anlage", "HD voice, robust on poor networks; mainly inside the PBX")),
    }
}

impl App {
    /// The page: the overview, or the section chosen there.
    pub fn settings_page(&mut self, ui: &mut egui::Ui) {
        let Some(section) = self.settings.section else {
            ui.heading(tr!("Einstellungen", "Settings"));
            ui.add_space(8.0);
            egui::ScrollArea::vertical().id_salt("overview").auto_shrink(false).show(ui, |ui| self.settings_overview(ui));
            return;
        };
        // Esc goes back, unless it closes a list or a window or leaves a field. egui has done
        // that before the page is drawn, so it is the last picture that tells.
        let mut back = ui.input(|i| i.key_pressed(egui::Key::Escape)) && !self.settings.esc_taken;
        // The back button of the mouse, wherever the pointer is, as in a browser. Only a window
        // that has to be answered first keeps the page.
        back |= ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra1)) && ui.memory(|m| m.top_modal_layer().is_none());
        ui.horizontal(|ui| {
            back |= ui.button(icon_text(ICON_ARROW_BACK)).on_hover_text(tr!("Zurück zur Übersicht", "Back to the overview")).clicked();
            ui.heading(section.title());
        });
        ui.add_space(8.0);
        // Each section has a scroll position of its own.
        egui::ScrollArea::vertical().id_salt(section).auto_shrink(false).show(ui, |ui| match section {
            Section::Ringing => {
                self.ringtone_settings(ui);
                ui.add_space(16.0);
                self.popup_settings(ui);
            }
            Section::Audio => self.audio_settings(ui),
            Section::Reach => self.reach_settings(ui),
            Section::Contacts => self.contact_settings(ui),
            Section::ContactCenter => self.cx_settings(ui),
            Section::Connection => {
                self.teleworker_settings(ui);
                self.codec_settings(ui);
            }
            Section::General => self.general_settings(ui),
        });
        let ctx = ui.ctx();
        self.settings.esc_taken = ctx.egui_wants_keyboard_input() || egui::Popup::is_any_open(ctx) || ctx.memory(|m| m.top_modal_layer().is_some());
        if back {
            self.settings = View::default();
        }
    }

    /// Opens the settings with this section.
    pub fn show_section(&mut self, section: Section) {
        self.page = Page::Settings;
        self.settings = View { section: Some(section), ..View::default() };
    }

    /// This section is on the screen.
    pub fn shows_settings(&self, section: Section) -> bool {
        self.page == Page::Settings && self.logged_in && self.settings.section == Some(section)
    }

    fn settings_overview(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 4.0;
        for section in Section::ALL {
            if section_row(ui, section, &self.section_state(section)).clicked() {
                self.show_section(section);
            }
        }
    }

    /// What the overview says about a section: how things are set now.
    fn section_state(&self, section: Section) -> String {
        match section {
            Section::Ringing => {
                let popup = match self.popup_corner {
                    Some(_) => trf!("Popup {}", "popup {}", popup::label(self.popup_corner).to_lowercase()),
                    None => popup::label(None).to_string(),
                };
                format!("{} · {} % · {popup}", self.ring_tone.label(), self.ring_volume)
            }
            Section::Audio => {
                let audio = self.audio.lock().unwrap();
                match (&audio.input, &audio.output) {
                    (None, None) => tr!("Standardgeräte", "Default devices").into(),
                    (input, output) => {
                        let name = |device: &Option<String>| device.clone().unwrap_or_else(|| default_device().into());
                        format!("{} · {}", name(input), name(output))
                    }
                }
            }
            Section::Reach => tr!("Wohin Anrufe in den einzelnen Status gehen", "Where calls go in each status").into(),
            Section::Contacts => {
                let names = if self.last_name_first { tr!("Nachname, Vorname", "Last, First") } else { tr!("Vorname Nachname", "First Last") };
                match self.address_books.len() {
                    0 => names.into(),
                    1 => trf!("{names} · 1 externes Adressbuch", "{names} · 1 external address book"),
                    n => trf!("{names} · {n} externe Adressbücher", "{names} · {n} external address books"),
                }
            }
            Section::ContactCenter if self.cx_login.server.is_empty() => tr!("Nicht eingerichtet", "Not set up").into(),
            Section::ContactCenter => self.agent.sign_in_state().unwrap_or_else(|| self.cx_login.server.clone()),
            Section::Connection => {
                let codecs = if self.codecs_chosen { tr!("Sprachcodecs selbst gewählt", "voice codecs chosen by you") } else { tr!("Sprachcodecs automatisch", "voice codecs automatic") };
                match (self.can_switch_account, self.teleworker) {
                    (false, _) => codecs.into(),
                    (true, true) => trf!("Teleworker an · {codecs}", "Teleworker on · {codecs}"),
                    (true, false) => trf!("Teleworker aus · {codecs}", "Teleworker off · {codecs}"),
                }
            }
            Section::General => {
                let look = match self.theme {
                    egui::ThemePreference::Light => tr!("Helle Darstellung", "Light appearance"),
                    egui::ThemePreference::Dark => tr!("Dunkle Darstellung", "Dark appearance"),
                    egui::ThemePreference::System => tr!("Automatische Darstellung", "Automatic appearance"),
                };
                match &self.update {
                    UpdateState::Available(release) => trf!("{look} · Version {} ist verfügbar", "{look} · version {} is available", release.version),
                    _ => trf!("{look} · Version {}", "{look} · version {}", update::CURRENT),
                }
            }
        }
    }

    /// The popup for calls.
    fn popup_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(theme::bold(tr!("Popup bei Anrufen", "Popup for calls")));
        let before = self.popup_corner;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("popup_corner").width(180.0).selected_text(popup::label(self.popup_corner)).show_ui(ui, |ui| {
                for corner in Corner::ALL.into_iter().map(Some).chain([None]) {
                    ui.selectable_value(&mut self.popup_corner, corner, popup::label(corner));
                }
            });
            let preview = ui.add_enabled(self.popup_corner.is_some() && self.state.call.is_none(), egui::Button::new(tr!("Vorschau", "Preview")));
            if preview.clicked() || self.popup_corner != before {
                self.popup_preview = Some(Instant::now());
            }
        });
        if self.popup_corner != before {
            self.persist();
        }
        ui.label(egui::RichText::new(tr!("Ecke des Hauptbildschirms, in der ein eingehender Anruf angezeigt wird, solange es klingelt. Während eines Gesprächs und bei ausgehenden Anrufen erscheint das Popup nur, solange du mit einem anderen Programm arbeitest. Ohne Popup kommt bei einem eingehenden Anruf das Hauptfenster nach vorn.", "The corner of the main screen in which an incoming call is shown while it rings. During a call and for outgoing calls the popup appears only while you work with another program. Without the popup the main window comes to the front for an incoming call.")).weak().small());
    }

    /// Microphone and speaker, what is done to the sound, and the devices that show calls.
    fn audio_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(theme::bold(tr!("Mikrofon und Lautsprecher", "Microphone and speaker")));
        let mut devices = self.audio.lock().unwrap().clone();
        let before = devices.clone();
        device_picker(ui, tr!("Mikrofon", "Microphone"), "audio_in", &self.inputs, &mut devices.input);
        device_picker(ui, tr!("Lautsprecher", "Speaker"), "audio_out", &self.outputs, &mut devices.output);
        if devices != before {
            *self.audio.lock().unwrap() = devices;
            self.persist();
        }
        ui.label(egui::RichText::new(tr!("Die Auswahl gilt ab dem nächsten Gespräch.", "The choice applies from the next call on.")).weak().small());
        ui.add_space(6.0);
        if ui.button(refresh_devices_text()).clicked() {
            self.refresh_devices();
        }
        ui.add_space(16.0);

        ui.label(theme::bold(tr!("Klang", "Sound")));
        let mut noise_suppression = before.noise_suppression;
        if ui.checkbox(&mut noise_suppression, tr!("Rauschunterdrückung für das Mikrofon", "Noise suppression for the microphone")).changed() {
            self.audio.lock().unwrap().noise_suppression = noise_suppression;
            self.persist();
        }
        ui.label(egui::RichText::new(tr!("Nimmt Hintergrundgeräusche heraus. Wirkt sofort, auch im Gespräch.", "Takes out background noise. Works at once, also during a call.")).weak().small());
        ui.add_space(6.0);
        let mut compressor = before.compressor;
        if ui.checkbox(&mut compressor, tr!("Lautstärke der Gegenstelle angleichen", "Even out the loudness of the other side")).changed() {
            self.audio.lock().unwrap().compressor = compressor;
            self.persist();
        }
        ui.label(
            egui::RichText::new(tr!(
                "Kompressor: hebt leise Gesprächspartner an und dämpft laute Spitzen. Wirkt sofort, auch im Gespräch.",
                "Compressor: lifts quiet callers and softens loud peaks. Works at once, also during a call."
            ))
            .weak()
            .small(),
        );
        ui.add_space(16.0);

        ui.label(theme::bold(if headset::SUPPORTED { tr!("Headset und Busylight", "Headset and Busylight") } else { "Busylight" }));
        if headset::SUPPORTED {
            if ui.checkbox(&mut self.headset_enabled, tr!("Headset-Tasten verwenden", "Use headset buttons")).changed() {
                self.headsets = headset::describe();
                self.persist();
            }
            let found = match self.headsets.as_slice() {
                [] => tr!("Kein USB-Headset mit Ruftaste gefunden.", "No USB headset with a call button found.").to_string(),
                headsets => trf!("Gefunden: {}", "Found: {}", headsets.join("; ")),
            };
            ui.label(egui::RichText::new(tr!("Annehmen, Auflegen und Stumm per Taste am USB-Headset; es zeigt Klingeln und Gespräch an.", "Answer, hang up and mute with the buttons of the USB headset; it shows ringing and calls.")).weak().small());
            ui.label(egui::RichText::new(found).weak().small());
            ui.add_space(6.0);
        }
        if ui.checkbox(&mut self.busylight_enabled, tr!("Anrufe am Busylight anzeigen", "Show calls on the Busylight")).changed() {
            self.persist();
        }
        ui.label(egui::RichText::new(tr!("Meldet Klingeln und Gespräch an das Programm RustyBusylight, wenn es läuft.", "Tells the program RustyBusylight about ringing and calls, if it runs.")).weak().small());
    }

    /// Looks for devices that were plugged in or taken away.
    fn refresh_devices(&mut self) {
        (self.inputs, self.outputs) = media::list_devices();
        self.headsets = headset::describe();
    }

    /// Where calls go: the statuses and the user's numbers, each in a window of its own.
    fn reach_settings(&mut self, ui: &mut egui::Ui) {
        if ui.button(tr!("Status verwalten ...", "Manage status ...")).clicked() && !self.status_window {
            self.status_window = true;
            let request = self.status_page.load();
            self.request_statuses(request);
        }
        ui.label(egui::RichText::new(tr!("Legt fest, wohin Anrufe in den einzelnen Status gehen.", "Sets where calls go in each status.")).weak().small());
        ui.add_space(16.0);

        if ui.button(tr!("Meine Nummern ...", "My numbers ...")).clicked() && !self.numbers_window {
            self.numbers_window = true;
            let request = self.numbers_page.load();
            self.request_numbers(request);
        }
        ui.label(egui::RichText::new(tr!("Eigene Nummern anlegen, an die Anrufe gehen können.", "Add numbers of your own that calls can go to.")).weak().small());
    }

    fn contact_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(theme::bold(tr!("Namen", "Names")));
        ui.horizontal(|ui| {
            let before = self.last_name_first;
            ui.selectable_value(&mut self.last_name_first, false, tr!("Vorname Nachname", "First Last"));
            ui.selectable_value(&mut self.last_name_first, true, tr!("Nachname, Vorname", "Last, First"));
            if self.last_name_first != before {
                sort_contacts(&mut self.contacts, self.last_name_first);
                sort_contacts(&mut self.own_contacts, self.last_name_first);
                sort_contacts(&mut self.phone_book, self.last_name_first);
                self.persist();
            }
        });
        ui.label(egui::RichText::new(tr!("Anzeige und Sortierung der Kontaktliste.", "How the contact list is shown and sorted.")).weak().small());
        ui.add_space(16.0);

        ui.label(theme::bold(tr!("Externe Adressbücher", "External address books")));
        if ui.button(tr!("Adressbücher verwalten ...", "Manage address books ...")).clicked() {
            self.books_window = true;
        }
        let books = match self.address_books.len() {
            0 => tr!("Adressbücher anderer Server, z. B. über CardDAV. Keines eingerichtet.", "Address books of other servers, e.g. through CardDAV. None set up.").to_string(),
            1 => trf!("1 Adressbuch mit {} Kontakten.", "1 address book with {} contacts.", self.phone_book.len()),
            n => trf!("{n} Adressbücher mit zusammen {} Kontakten.", "{n} address books with {} contacts in all.", self.phone_book.len()),
        };
        ui.label(egui::RichText::new(books).weak().small());
    }

    /// The login at the contact center.
    fn cx_settings(&mut self, ui: &mut egui::Ui) {
        match self.cx_form.show(ui, &self.cx_login, &self.agent) {
            agent::Action::None => {}
            agent::Action::Save(login) => {
                self.cx_login = login;
                self.persist();
                let ctx = ui.ctx().clone();
                self.start_agent(&ctx);
            }
            agent::Action::Remove => {
                self.cx_login = CxLogin::default();
                self.persist();
                self.agent.stop();
            }
        }
    }

    /// Whether the phone registers through the gateway, if that can be chosen.
    fn teleworker_settings(&mut self, ui: &mut egui::Ui) {
        if !self.can_switch_account {
            return;
        }
        ui.label(theme::bold("Teleworker"));
        // As in the Mitel client, the account cannot be changed during a call.
        let idle = self.state.call.is_none();
        let mut teleworker = self.teleworker;
        if ui.add_enabled(idle, egui::Checkbox::new(&mut teleworker, tr!("Teleworker verwenden", "Use teleworker"))).changed() {
            self.set_teleworker(teleworker);
        }
        ui.label(
            egui::RichText::new(if idle {
                tr!("An: Anmeldung über das Gateway, von überall. Aus: direkt an der Telefonanlage, nur im Firmennetz.", "On: signs in through the gateway, from anywhere. Off: directly at the PBX, in the company network only.")
            } else {
                tr!("Während eines Gesprächs nicht änderbar.", "Cannot be changed during a call.")
            })
            .weak()
            .small(),
        );
        ui.add_space(16.0);
    }

    /// The look of the window, updates, and what is to be known about this installation.
    fn general_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(theme::bold(tr!("Darstellung", "Appearance")));
        ui.horizontal(|ui| {
            let before = self.theme;
            ui.selectable_value(&mut self.theme, egui::ThemePreference::Light, tr!("Hell", "Light"));
            ui.selectable_value(&mut self.theme, egui::ThemePreference::Dark, tr!("Dunkel", "Dark"));
            ui.selectable_value(&mut self.theme, egui::ThemePreference::System, tr!("Automatisch", "Automatic"));
            if self.theme != before {
                ui.ctx().set_theme(self.theme);
                self.persist();
            }
        });
        ui.add_space(8.0);
        if ui.checkbox(&mut self.status_signs, tr!("Farbenblind-Modus", "Colour-blind mode")).changed() {
            self.persist();
        }
        ui.label(egui::RichText::new(tr!("Zeigt den Status mit Symbolen statt nur mit Farben.", "Shows the status with signs, not with colours only.")).weak().small());
        if self.status_signs {
            ui.add_space(4.0);
            mark::legend(ui);
        }
        ui.add_space(16.0);
        self.update_settings(ui);
        ui.add_space(16.0);
        if let Some(store) = self.store.as_ref().filter(|store| store.key_in_file()) {
            ui.label(theme::bold(tr!("Gespeicherte Daten", "Saved data")));
            let text = tr!(
                "Der Schlüssel der gespeicherten Daten liegt als Datei im Datenordner und ist nur durch die Dateirechte geschützt, weil er nicht im Schlüsselbund (KWallet, GNOME Keyring) abgelegt werden konnte.",
                "The key of the saved data lies in a file in the data folder and is protected by the file's permissions only, because it could not be put into the keyring (KWallet, GNOME Keyring)."
            );
            ui.label(egui::RichText::new(text).weak().small());
            if let Some(problem) = store.keyring_problem() {
                ui.label(egui::RichText::new(trf!("Meldung des Schlüsselbunds: {problem}", "The keyring said: {problem}")).weak().small());
            }
            ui.add_space(16.0);
        }
        ui.label(theme::bold("GitHub"));
        for (name, page, about) in [
            ("miphone", MIPHONE_PAGE, tr!("Quelltext und alle Versionen dieses Programms.", "Source code and all versions of this program.")),
            ("RustyBusylight", BUSYLIGHT_PAGE, tr!("Das Programm, über das miphone Anrufe am Busylight anzeigt.", "The program through which miphone shows calls on the Busylight.")),
        ] {
            ui.hyperlink_to(name, page).on_hover_text(page);
            ui.label(egui::RichText::new(about).weak().small());
        }
        ui.add_space(16.0);
        // Tells a slow window apart: `Cpu` means the picture is computed without a graphics card.
        ui.label(egui::RichText::new(trf!("Grafikausgabe: {}", "Graphics output: {}", self.renderer)).weak().small());
    }

    /// Which audio codecs are offered, and in which order.
    fn codec_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(theme::bold(tr!("Sprachcodecs", "Voice codecs")));
        let in_use = self.codecs.iter().filter(|(_, on)| *on).count();
        let count = self.codecs.len();
        let mut rows = self.codecs.clone();
        let mut swap = None;
        for (i, (codec, on)) in rows.iter_mut().enumerate() {
            let (name, about) = codec_text(*codec);
            ui.horizontal(|ui| {
                // One codec at least stays in use.
                ui.add_enabled(!(*on && in_use == 1), egui::Checkbox::new(on, name));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(i + 1 < count, egui::Button::new(icon_text(ICON_ARROW_DOWNWARD))).on_hover_text(tr!("Nach unten", "Move down")).clicked() {
                        swap = Some((i, i + 1));
                    }
                    if ui.add_enabled(i > 0, egui::Button::new(icon_text(ICON_ARROW_UPWARD))).on_hover_text(tr!("Nach oben", "Move up")).clicked() {
                        swap = Some((i - 1, i));
                    }
                });
            });
            ui.label(egui::RichText::new(about).weak().small());
        }
        if let Some((a, b)) = swap {
            rows.swap(a, b);
        }
        if rows != self.codecs {
            self.choose_codecs(rows);
            self.persist();
        }
        ui.add_space(4.0);
        let origin = if self.codecs_chosen {
            tr!("Selbst gewählt.", "Chosen by you.")
        } else if self.profile_codecs.is_some() {
            tr!("Automatisch: wie vom MiCollab-Server vorgegeben.", "Automatic: as the MiCollab server gives them.")
        } else {
            tr!("Automatisch: Voreinstellung des Programms.", "Automatic: the program's default.")
        };
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(origin).small());
            if self.codecs_chosen && ui.button(tr!("Automatisch", "Automatic")).on_hover_text(tr!("Codecs wieder vom Server übernehmen", "Take the codecs from the server again")).clicked() {
                self.automatic_codecs_again();
                self.persist();
            }
        });
        ui.label(
            egui::RichText::new(tr!(
                "Angehakte Codecs werden in dieser Reihenfolge angeboten. Bietet die Gegenstelle an, gilt ihre Reihenfolge. Gilt ab dem nächsten Gespräch.",
                "Ticked codecs are offered in this order. When the other side makes the offer, its order counts. Applies from the next call on."
            ))
            .weak()
            .small(),
        );
    }

    /// Whether the program looks for updates, and what it found.
    fn update_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(theme::bold("Updates"));
        if update::REPOSITORY.is_none() {
            let text = trf!("Version {}, selbst gebaut. Updates gibt es nur für die veröffentlichten Versionen.", "Version {}, self-built. Updates exist for the published versions only.", update::CURRENT);
            ui.label(egui::RichText::new(text).weak().small());
            return;
        }
        if !update::can_install() {
            let text = trf!(
                "Version {}. Der Ordner des Programms ist nicht beschreibbar; dort kann es sich nicht selbst aktualisieren.",
                "Version {}. The folder of the program cannot be written to; there it cannot update itself.",
                update::CURRENT
            );
            ui.label(egui::RichText::new(text).weak().small());
            return;
        }
        if ui.checkbox(&mut self.update_check, tr!("Automatisch nach Updates suchen", "Look for updates automatically")).changed() {
            self.persist();
        }
        ui.label(egui::RichText::new(tr!("Beim Start und danach alle sechs Stunden. Vor dem Installieren wird gefragt.", "At the start and then every six hours. You are asked before anything is installed.")).weak().small());
        ui.add_space(6.0);
        let busy = matches!(self.update, UpdateState::Checking | UpdateState::Installing(_) | UpdateState::Restarting);
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy, egui::Button::new(tr!("Jetzt suchen", "Check now"))).clicked() {
                let ctx = ui.ctx().clone();
                self.look_for_update(&ctx, true);
            }
            if matches!(self.update, UpdateState::Available(_)) && ui.button(tr!("Installieren ...", "Install ...")).clicked() {
                self.update_window = true;
            }
        });
        let text = match &self.update {
            UpdateState::Unknown => trf!("Installiert ist Version {}.", "Version {} is installed.", update::CURRENT),
            UpdateState::Checking => tr!("Suche läuft ...", "Checking ...").to_string(),
            UpdateState::Current => trf!("Version {} ist aktuell.", "Version {} is up to date.", update::CURRENT),
            UpdateState::Available(release) => trf!("Version {} ist verfügbar. Installiert ist {}.", "Version {} is available. Installed is {}.", release.version, update::CURRENT),
            UpdateState::Installing(release) => trf!("Version {} wird geladen ...", "Downloading version {} ...", release.version),
            UpdateState::Restarting => tr!("Das Update ist installiert. miphone startet neu, sobald kein Gespräch läuft.", "The update is installed. miphone starts again as soon as no call is in progress.").to_string(),
            UpdateState::Failed { error, .. } => error.clone(),
        };
        ui.label(egui::RichText::new(text).weak().small());
    }

    /// Where the ringtone plays, which one and how loud.
    fn ringtone_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(theme::bold(tr!("Klingelton", "Ringtone")));
        let (outputs_before, tone_before) = (self.ring_outputs.clone(), self.ring_tone.clone());

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(tr!("Ausgabegeräte", "Output devices"));
            if ui.button(icon_text(ICON_REFRESH)).on_hover_text(refresh_devices_text()).clicked() {
                self.refresh_devices();
            }
        });
        let chosen = match self.ring_outputs.as_slice() {
            [] => default_device().to_string(),
            [one] => one.clone(),
            several => trf!("{} Geräte", "{} devices", several.len()),
        };
        // Devices chosen earlier that are unplugged now stay in the list, to be unticked.
        let missing: Vec<String> = self.ring_outputs.iter().filter(|name| !self.outputs.contains(name)).cloned().collect();
        egui::ComboBox::from_id_salt("ring_out")
            .width(280.0)
            .selected_text(chosen)
            // Several devices can be ticked, so a click inside does not close the list.
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                if ui.selectable_label(self.ring_outputs.is_empty(), default_device()).clicked() {
                    self.ring_outputs.clear();
                }
                for name in self.outputs.iter().chain(&missing) {
                    let mut ticked = self.ring_outputs.contains(name);
                    if ui.checkbox(&mut ticked, name).changed() {
                        self.ring_outputs.retain(|n| n != name);
                        if ticked {
                            self.ring_outputs.push(name.clone());
                        }
                    }
                }
            });

        ui.add_space(4.0);
        ui.label(tr!("Ton", "Tone"));
        let mut browse = false;
        egui::ComboBox::from_id_salt("ring_tone").width(280.0).selected_text(self.ring_tone.label()).show_ui(ui, |ui| {
            for index in 0..ringtone::BUILTIN.len() {
                ui.selectable_value(&mut self.ring_tone, Tone::Builtin(index), Tone::Builtin(index).label());
            }
            // The user's own file, once one was picked.
            if let Tone::File(path) = &self.ring_tone {
                let _ = ui.selectable_label(true, self.ring_tone.label()).on_hover_text(path.to_string_lossy());
            }
            browse = ui.selectable_label(false, tr!("Durchsuche...", "Browse...")).clicked();
        });
        if browse {
            let dialog = rfd::FileDialog::new().set_title(tr!("Klingelton wählen", "Choose a ringtone")).add_filter(tr!("Audiodateien", "Audio files"), &ringtone::FILE_EXTENSIONS);
            if let Some(path) = dialog.pick_file() {
                self.ring_tone = Tone::File(path);
            }
        }

        ui.add_space(4.0);
        ui.label(tr!("Lautstärke", "Volume"));
        ui.horizontal(|ui| {
            let slider = ui.add(egui::Slider::new(&mut self.ring_volume, 0..=100).suffix(" %"));
            if slider.changed() {
                if let Some(ringer) = &self.ringer {
                    ringer.set_volume(self.ring_volume as f32 / 100.0);
                }
            }
            // Saved once the slider is let go, not for every step on the way.
            if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                self.persist();
            }
            if ui.button(if self.ring_preview { tr!("Stopp", "Stop") } else { tr!("Anhören", "Listen") }).clicked() {
                self.ring_preview = !self.ring_preview;
            }
        });

        if self.ring_outputs != outputs_before || self.ring_tone != tone_before {
            self.persist();
            // What is playing starts again with the new choice.
            self.ringer = None;
        }
    }
}

/// Drop-down for one audio device; `None` stands for the system default.
fn device_picker(ui: &mut egui::Ui, label: &str, id: &str, names: &[String], selected: &mut Option<String>) {
    ui.add_space(4.0);
    ui.label(label);
    egui::ComboBox::from_id_salt(id)
        .width(280.0)
        .selected_text(selected.clone().unwrap_or_else(|| default_device().into()))
        .show_ui(ui, |ui| {
            ui.selectable_value(selected, None, default_device());
            for name in names {
                ui.selectable_value(selected, Some(name.clone()), name);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mark::Mark;
    use crate::window::TITLE_BAR_HEIGHT;
    use crate::NAV_SIZE;
    use egui_material_icons::icons::ICON_SETTINGS;

    /// What the window has for a page when the program starts for the first time: without title
    /// bar, header and status bar.
    const FIRST_SIZE: egui::Vec2 = egui::vec2(400.0 - NAV_SIZE.x, 660.0 - TITLE_BAR_HEIGHT - 54.0 - 24.0);

    /// The settings without a window, operated by mouse and keyboard.
    struct Shown {
        app: App,
        ctx: egui::Context,
        time: f64,
        size: egui::Vec2,
        /// The texts of the last picture and where they are.
        texts: Vec<(String, egui::Rect)>,
        /// The pages that were opened in the browser.
        opened: Vec<String>,
    }

    impl Shown {
        fn new(variant: &str, size: egui::Vec2) -> Shown {
            let ctx = egui::Context::default();
            let mut app = App::empty(&eframe::CreationContext::_new_kittest(ctx.clone()));
            ctx.set_zoom_factor(1.0);
            app.enter_demo(variant);
            app.can_switch_account = true;
            let mut shown = Shown { app, ctx, time: 0.0, size, texts: Vec::new(), opened: Vec::new() };
            shown.draw(vec![]);
            shown.draw(vec![]);
            shown
        }

        fn draw(&mut self, events: Vec<egui::Event>) {
            self.time += 0.1;
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)), time: Some(self.time), events, ..Default::default() };
            let app = &mut self.app;
            let mut output = self.ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| app.settings_page(ui));
            });
            output.textures_delta.clear(); // nothing is drawn for real
            self.opened.extend(output.platform_output.commands.iter().filter_map(|command| if let egui::OutputCommand::OpenUrl(open) = command { Some(open.url.clone()) } else { None }));
            let text = |clipped: &egui::epaint::ClippedShape| if let egui::Shape::Text(text) = &clipped.shape { Some((text.galley.text().to_string(), text.visual_bounding_rect())) } else { None };
            self.texts = output.shapes.iter().filter_map(text).collect();
        }

        fn shows(&self, text: &str) -> bool {
            self.texts.iter().any(|(shown, _)| shown == text)
        }

        fn click(&mut self, text: &str) {
            let pos = self.texts.iter().find(|(shown, _)| shown == text).unwrap_or_else(|| panic!("{text:?} is not shown")).1.center();
            let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            for events in [vec![egui::Event::PointerMoved(pos)], vec![button(true)], vec![button(false)], vec![]] {
                self.draw(events);
            }
        }

        fn escape(&mut self) {
            self.draw(vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }]);
            self.draw(vec![]);
        }

        fn section(&self) -> Option<Section> {
            self.app.settings.section
        }
    }

    #[test]
    fn every_section_opens_from_the_overview_and_goes_back() {
        let mut page = Shown::new("settings", FIRST_SIZE);
        for section in Section::ALL {
            page.click(section.title());
            assert_eq!(page.section(), Some(section));
            assert!(!page.shows(tr!("Einstellungen", "Settings")), "the overview is gone");
            page.click(ICON_ARROW_BACK.codepoint);
            assert_eq!(page.section(), None);
            page.click(section.title());
            page.escape();
            assert_eq!(page.section(), None, "Esc goes back from {section:?}");
        }
    }

    #[test]
    fn the_back_button_of_the_mouse_goes_back() {
        let click = |page: &mut Shown, button| {
            let event = |pressed| egui::Event::PointerButton { pos: egui::pos2(150.0, 400.0), button, pressed, modifiers: Default::default() };
            page.draw(vec![event(true)]);
            page.draw(vec![event(false)]);
        };
        let mut page = Shown::new("audio", FIRST_SIZE);
        for other in [egui::PointerButton::Primary, egui::PointerButton::Secondary, egui::PointerButton::Extra2] {
            click(&mut page, other);
            assert_eq!(page.section(), Some(Section::Audio), "{other:?} stays");
        }
        click(&mut page, egui::PointerButton::Extra1);
        assert_eq!(page.section(), None);
        click(&mut page, egui::PointerButton::Extra1);
        assert!(page.section().is_none() && page.app.page == Page::Settings, "the overview stays");
    }

    #[test]
    fn nothing_has_to_be_scrolled_in_the_first_window() {
        // High enough to show everything, to see where it ends.
        let high = egui::vec2(FIRST_SIZE.x, 3000.0);
        let end = |page: &Shown| page.texts.iter().filter(|(text, _)| !text.is_empty()).map(|(_, rect)| rect.bottom()).fold(0.0, f32::max);
        let overview = Shown::new("settings", high);
        assert!(end(&overview) < FIRST_SIZE.y - 8.0, "the overview ends at {}", end(&overview));
        for section in Section::ALL {
            let mut page = Shown::new("settings", high);
            page.click(section.title());
            assert!(end(&page) < FIRST_SIZE.y - 8.0, "{section:?} ends at {}", end(&page));
        }
        let mut page = Shown::new("general", high);
        page.app.status_signs = true;
        page.draw(vec![]);
        assert!(end(&page) < FIRST_SIZE.y - 8.0, "with the signs it ends at {}", end(&page));
    }

    #[test]
    fn the_signs_for_the_statuses_are_switched_on_and_explained() {
        let mut page = Shown::new("general", FIRST_SIZE);
        assert!(!page.app.status_signs && !page.shows(Mark::DoNotDisturb.label()));
        page.click(tr!("Farbenblind-Modus", "Colour-blind mode"));
        assert!(page.app.status_signs);
        assert!(Mark::ALL.iter().all(|mark| page.shows(mark.label())), "{:?}", page.texts);
        page.click(tr!("Farbenblind-Modus", "Colour-blind mode"));
        assert!(!page.app.status_signs && !page.shows(Mark::DoNotDisturb.label()));
    }

    #[test]
    fn the_general_page_leads_to_github() {
        let mut page = Shown::new("general", FIRST_SIZE);
        page.click("miphone");
        page.click("RustyBusylight");
        assert_eq!(page.opened, [MIPHONE_PAGE, BUSYLIGHT_PAGE]);
    }

    #[test]
    fn escape_first_closes_a_list_or_leaves_a_field() {
        let mut page = Shown::new("ringing", FIRST_SIZE);
        page.click(&popup::label(page.app.popup_corner).to_string());
        assert!(page.shows(popup::label(None)), "the list is open");
        page.escape();
        assert!(!page.shows(popup::label(None)));
        assert_eq!(page.section(), Some(Section::Ringing));
        page.escape();
        assert_eq!(page.section(), None);

        let mut page = Shown::new("cx", FIRST_SIZE);
        page.click("cx.example.org");
        assert!(page.ctx.egui_wants_keyboard_input());
        page.escape();
        assert_eq!(page.section(), Some(Section::ContactCenter));
        page.escape();
        assert_eq!(page.section(), None);
    }

    #[test]
    fn the_samples_end_with_their_section() {
        let mut page = Shown::new("ringing", FIRST_SIZE);
        let ctx = page.ctx.clone();
        page.app.popup_preview = Some(Instant::now());
        page.app.update_popup(&ctx);
        assert!(page.app.popup_preview.is_some());
        page.app.ring_preview = true;
        page.escape();
        page.app.update_popup(&ctx);
        page.app.update_ringer();
        assert!(page.app.popup_preview.is_none());
        assert!(!page.app.ring_preview && page.app.ringer.is_none());
    }

    #[test]
    fn the_sidebar_always_opens_the_overview() {
        let mut page = Shown::new("audio", FIRST_SIZE);
        let ctx = page.ctx.clone();
        let at = egui::pos2(20.0, 20.0);
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        for events in [vec![], vec![egui::Event::PointerMoved(at)], vec![button(true)], vec![button(false)]] {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, NAV_SIZE)), events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| page.app.nav_entry(ui, Page::Settings, ICON_SETTINGS, "Settings", "Settings"));
            output.textures_delta.clear();
        }
        assert_eq!(page.section(), None);
    }

    #[test]
    fn the_overview_tells_how_things_are_set() {
        let mut page = Shown::new("settings", FIRST_SIZE);
        assert!(page.shows(tr!("Nicht eingerichtet", "Not set up")));
        let tops: Vec<f32> = Section::ALL.iter().map(|section| page.texts.iter().find(|(text, _)| text == section.title()).unwrap().1.top()).collect();
        assert!(tops.windows(2).all(|pair| pair[1] - pair[0] > ROW_HEIGHT), "the lines do not overlap: {tops:?}");
        page.app.popup_corner = None;
        page.app.ring_volume = 35;
        assert!(page.app.section_state(Section::Ringing).ends_with(&format!("35 % · {}", popup::label(None))));
        page.app.last_name_first = true;
        assert!(page.app.section_state(Section::Contacts).starts_with(tr!("Nachname, Vorname", "Last, First")));
        page.app.audio.lock().unwrap().output = Some("Headset".into());
        assert_eq!(page.app.section_state(Section::Audio), format!("{} · Headset", default_device()));
    }
}
