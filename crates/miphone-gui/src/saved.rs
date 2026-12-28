//! Settings and data kept for the next start.

use eframe::egui;
use miphone::ringtone::Tone;
use miphone::store::{Settings, Store};
use miphone::{tr, trf};

use crate::contacts::ContactTab;
use crate::devices::{codec_rows, DEFAULT_RING_VOLUME};
use crate::history::{HISTORY_SHOWN, HistoryEntry};
use crate::login::LoginForm;
use crate::popup::{self, Corner};
use crate::widgets::Widget;
use crate::{agent, profile_argument, App};

pub fn theme_name(theme: egui::ThemePreference) -> &'static str {
    match theme {
        egui::ThemePreference::Light => "light",
        egui::ThemePreference::Dark => "dark",
        egui::ThemePreference::System => "system",
    }
}

pub fn theme_from_name(name: &str) -> egui::ThemePreference {
    match name {
        "light" => egui::ThemePreference::Light,
        "dark" => egui::ThemePreference::Dark,
        _ => egui::ThemePreference::System,
    }
}

impl App {
    /// Loads settings and history from the encrypted store and logs in if the user chose to stay logged in.
    pub fn restore(&mut self, ctx: &egui::Context) {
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

    /// Opens the store again after a reset removed it. Does nothing if it is open.
    pub fn ensure_store(&mut self) {
        if self.store.is_none() && self.store_usable {
            self.store = Store::open(profile_argument().as_deref()).ok();
        }
    }

    /// Deletes everything miphone has saved and returns the window to its first-start state.
    pub fn reset_everything(&mut self, ctx: &egui::Context) {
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

    /// Writes the current settings to the encrypted store.
    pub fn persist(&mut self) {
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
}
