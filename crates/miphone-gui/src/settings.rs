//! The page with the settings.

use std::time::Instant;

use eframe::egui;
use egui_material_icons::icon_text;
use egui_material_icons::icons::{ICON_ARROW_DOWNWARD, ICON_ARROW_UPWARD};
use miphone::media::{self, AudioCodec, Law};
use miphone::ringtone::{self, Tone};
use miphone::store::CxLogin;
use miphone::{headset, update};
use miphone::{tr, trf};

use crate::popup::{self, Corner};
use crate::{agent, sort_contacts, theme, App, UpdateState};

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
    pub fn settings_page(&mut self, ui: &mut egui::Ui) {
        ui.heading(tr!("Einstellungen", "Settings"));
        ui.add_space(10.0);
        if self.can_switch_account {
            ui.label(theme::bold(tr!("Telefonie", "Telephony")));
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
        ui.add_space(16.0);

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
        ui.add_space(16.0);

        ui.label(theme::bold("Status"));
        if ui.button(tr!("Status verwalten ...", "Manage status ...")).clicked() && !self.status_window {
            self.status_window = true;
            let request = self.status_page.load();
            self.request_statuses(request);
        }
        ui.label(egui::RichText::new(tr!("Legt fest, wohin Anrufe in den einzelnen Status gehen.", "Sets where calls go in each status.")).weak().small());
        ui.add_space(16.0);

        ui.label(theme::bold(tr!("Nummern", "Numbers")));
        if ui.button(tr!("Meine Nummern ...", "My numbers ...")).clicked() && !self.numbers_window {
            self.numbers_window = true;
            let request = self.numbers_page.load();
            self.request_numbers(request);
        }
        ui.label(egui::RichText::new(tr!("Eigene Nummern anlegen, an die Anrufe gehen können.", "Add numbers of your own that calls can go to.")).weak().small());
        ui.add_space(16.0);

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
        ui.add_space(16.0);

        ui.label(theme::bold(tr!("Kontakte", "Contacts")));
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
        ui.add_space(6.0);
        if ui.button(tr!("Externe Adressbücher ...", "External address books ...")).clicked() {
            self.books_window = true;
        }
        let books = match self.address_books.len() {
            0 => tr!("Adressbücher anderer Server, z. B. über CardDAV. Keines eingerichtet.", "Address books of other servers, e.g. through CardDAV. None set up.").to_string(),
            1 => trf!("1 Adressbuch mit {} Kontakten.", "1 address book with {} contacts.", self.phone_book.len()),
            n => trf!("{n} Adressbücher mit zusammen {} Kontakten.", "{n} address books with {} contacts in all.", self.phone_book.len()),
        };
        ui.label(egui::RichText::new(books).weak().small());
        ui.add_space(16.0);

        ui.label(theme::bold("Audio"));
        let mut devices = self.audio.lock().unwrap().clone();
        let before = devices.clone();
        device_picker(ui, tr!("Mikrofon", "Microphone"), "audio_in", &self.inputs, &mut devices.input);
        device_picker(ui, tr!("Lautsprecher", "Speaker"), "audio_out", &self.outputs, &mut devices.output);
        if devices != before {
            *self.audio.lock().unwrap() = devices;
            self.persist();
        }
        ui.add_space(6.0);
        if ui.button(tr!("Geräteliste aktualisieren", "Refresh the device list")).clicked() {
            (self.inputs, self.outputs) = media::list_devices();
            self.headsets = headset::describe();
        }
        ui.label(egui::RichText::new(tr!("Die Auswahl gilt ab dem nächsten Gespräch.", "The choice applies from the next call on.")).weak().small());
        ui.add_space(6.0);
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
        ui.add_space(6.0);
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
        ui.add_space(16.0);
        self.codec_settings(ui);
        ui.add_space(16.0);
        self.ringtone_settings(ui);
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
        // Tells a slow window apart: `Cpu` means the picture is computed without a graphics card.
        ui.label(egui::RichText::new(trf!("Darstellung: {}", "Rendering: {}", self.renderer)).weak().small());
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
        ui.label(tr!("Ausgabegeräte", "Output devices"));
        let chosen = match self.ring_outputs.as_slice() {
            [] => tr!("Standardgerät", "Default device").to_string(),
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
                if ui.selectable_label(self.ring_outputs.is_empty(), tr!("Standardgerät", "Default device")).clicked() {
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
        .selected_text(selected.clone().unwrap_or_else(|| tr!("Standardgerät", "Default device").into()))
        .show_ui(ui, |ui| {
            ui.selectable_value(selected, None, tr!("Standardgerät", "Default device"));
            for name in names {
                ui.selectable_value(selected, Some(name.clone()), name);
            }
        });
}
