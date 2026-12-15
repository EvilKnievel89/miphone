//! The page "Manage status": where calls go in each of the user's statuses.

use eframe::egui;
use egui_material_icons::icons::{ICON_EDIT, ICON_REFRESH};
use egui_material_icons::icon_text;
use miphone::micollab::teams_status_name;
use miphone::routing::{Destination, Overview, Routing, SendTo, StatusSettings, CLIENT_DEFAULT, SYSTEM_DEFAULT};
use miphone::{tr, trf};

use crate::theme::{self, Palette};

/// What the page wants from the server.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Load,
    Save { id: serde_json::Value, routing: Routing },
}

pub enum Reply {
    Loaded(Result<Overview, String>),
    Saved(Result<(), String>),
}

#[derive(Default)]
pub struct Page {
    overview: Option<Overview>,
    /// A request is under way.
    busy: bool,
    error: Option<String>,
    note: Option<String>,
    /// The status being changed and what was chosen for it so far.
    form: Option<(StatusSettings, Routing)>,
    /// What was saved last, to compare with what the server then has.
    saved: Option<(serde_json::Value, Routing)>,
}

fn name(status: &StatusSettings) -> &str {
    if status.from_teams { teams_status_name(&status.name) } else { &status.name }
}

fn destination_name(destinations: &[Destination], id: i64) -> String {
    match (id, destinations.iter().find(|d| d.id == id)) {
        (SYSTEM_DEFAULT, _) => tr!("PBX-Standard", "PBX default").into(),
        (CLIENT_DEFAULT, _) => tr!("MiCollab Client-Standard", "MiCollab client default").into(),
        (_, Some(d)) => {
            let label = match d.label.as_str() {
                "DeskPhone" => tr!("Tischtelefon", "Desk phone"),
                "SoftPhone" => "Softphone",
                other => other,
            };
            if label.is_empty() { d.number.clone() } else { format!("{label} ({})", d.number) }
        }
        // Kept as it is unless another one is chosen.
        (_, None) => tr!("Unbekanntes Ziel", "Unknown destination").into(),
    }
}

fn send_to_name(destinations: &[Destination], send_to: &SendTo) -> String {
    match send_to {
        SendTo::One(id) => destination_name(destinations, *id),
        SendTo::RingGroup(phones) => {
            let names: Vec<String> = phones.iter().map(|id| destination_name(destinations, *id)).collect();
            trf!("Rufgruppe: {}", "Ring group: {}", names.join(", "))
        }
    }
}

/// A choice among destinations, in full width.
fn picker(ui: &mut egui::Ui, title: &str, salt: &str, options: &[i64], destinations: &[Destination], chosen: &mut i64) {
    ui.label(title);
    egui::ComboBox::from_id_salt(salt).width(ui.available_width()).selected_text(destination_name(destinations, *chosen)).show_ui(ui, |ui| {
        for id in options {
            ui.selectable_value(chosen, *id, destination_name(destinations, *id));
        }
    });
    ui.add_space(10.0);
}

impl Page {
    /// Asks for the current state, as when the page is opened.
    pub fn load(&mut self) -> Request {
        *self = Page { overview: self.overview.take(), busy: true, ..Page::default() };
        Request::Load
    }

    /// The request could not be handed over.
    pub fn not_connected(&mut self) {
        self.busy = false;
        self.error = Some(tr!("Keine Verbindung zum MiCollab-Server", "No connection to the MiCollab server").into());
    }

    pub fn on_reply(&mut self, reply: Reply) {
        match reply {
            // The list follows; the page stays busy until it is there.
            Reply::Saved(Ok(())) => self.form = None,
            Reply::Saved(Err(error)) => {
                self.busy = false;
                self.saved = None;
                self.error = Some(trf!("Speichern fehlgeschlagen: {error}", "Saving failed: {error}"));
            }
            Reply::Loaded(Ok(overview)) => {
                self.busy = false;
                self.error = None;
                if let Some((id, routing)) = self.saved.take() && let Some(status) = overview.statuses.iter().find(|s| s.id == id) {
                    let name = name(status);
                    self.note = Some(if status.routing == routing {
                        trf!("„{name}“ ist gespeichert.", "\"{name}\" is saved.")
                    } else {
                        trf!("Der Server hat „{name}“ nicht genau so übernommen. Bitte die Angaben unten prüfen.", "The server did not take \"{name}\" over exactly. Please check what it says below.")
                    });
                }
                self.overview = Some(overview);
            }
            Reply::Loaded(Err(error)) => {
                self.busy = false;
                self.error = Some(match self.saved.take() {
                    Some(_) => trf!("Gespeichert, aber der neue Stand konnte nicht geladen werden: {error}", "Saved, but the new state could not be loaded: {error}"),
                    None => error,
                });
            }
        }
    }

    /// Opens a status to change, by its place in the list. For the demo mode.
    pub fn open(&mut self, index: usize) {
        self.form = self.overview.as_ref().and_then(|o| o.statuses.get(index)).map(|s| (s.clone(), s.routing.clone()));
    }

    /// Draws the page. `teams`: the server takes the status from Microsoft Teams.
    pub fn show(&mut self, ui: &mut egui::Ui, teams: bool) -> Option<Request> {
        if self.form.is_some() { self.form_page(ui) } else { self.list(ui, teams) }
    }

    fn list(&mut self, ui: &mut egui::Ui, teams: bool) -> Option<Request> {
        let mut request = None;
        ui.horizontal(|ui| {
            ui.heading(tr!("Status verwalten", "Manage status"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.busy {
                    ui.add(egui::Spinner::new().size(16.0));
                } else if ui.button(icon_text(ICON_REFRESH)).on_hover_text(tr!("Neu laden", "Load again")).clicked() {
                    request = Some(self.load());
                }
            });
        });
        let mut intro = String::new();
        if teams {
            intro.push_str(tr!("Welcher Status gilt, bestimmt Microsoft Teams. ", "Microsoft Teams decides which status applies. "));
        }
        intro.push_str(tr!(
            "Hier wird festgelegt, wohin Anrufe in den einzelnen Status gehen. Das gilt auf dem Server und damit für alle Telefone und MiCollab.",
            "Here you set where calls go in each status. This is kept on the server and so holds for all phones and MiCollab."
        ));
        ui.label(egui::RichText::new(intro).weak().small());
        ui.add_space(8.0);
        self.messages(ui);
        let Some(overview) = &self.overview else { return request };
        if !overview.supported {
            ui.label(tr!("Bei dieser Telefonanlage lassen sich die Status nur im MiCollab-Client ändern.", "With this telephone system the statuses can only be changed in the MiCollab client."));
            ui.add_space(8.0);
        }
        let mut order: Vec<usize> = (0..overview.statuses.len()).collect();
        order.sort_by_key(|i| name(&overview.statuses[*i]).to_lowercase());
        let mut open = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for index in order {
                let status = &overview.statuses[index];
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let edit = ui.add_enabled(overview.supported && !self.busy, egui::Button::new(icon_text(ICON_EDIT)));
                        edit.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, trf!("{} bearbeiten", "Edit {}", name(status))));
                        if edit.on_hover_text(tr!("Bearbeiten", "Edit")).clicked() {
                            open = Some(index);
                        }
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            ui.horizontal(|ui| {
                                ui.label(theme::bold(name(status)));
                                if status.active {
                                    ui.label(egui::RichText::new(tr!("gilt gerade", "applies now")).small().color(Palette::of(ui).accent));
                                }
                            });
                            let summary = if status.do_not_disturb {
                                tr!("Bitte nicht stören", "Do not disturb").to_string()
                            } else {
                                let go = |id| destination_name(&overview.destinations, id);
                                trf!(
                                    "Anrufe an: {}\nBesetzt: {}  ·  Keine Antwort: {}",
                                    "Calls to: {}\nBusy: {}  ·  No answer: {}",
                                    send_to_name(&overview.destinations, &status.routing.send_to),
                                    go(status.routing.busy),
                                    go(status.routing.no_answer)
                                )
                            };
                            ui.label(egui::RichText::new(summary).small());
                        });
                    });
                });
                ui.separator();
            }
        });
        if let Some(index) = open {
            (self.note, self.error) = (None, None);
            self.open(index);
        }
        request
    }

    fn messages(&self, ui: &mut egui::Ui) {
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            ui.add_space(8.0);
        }
        if let Some(note) = &self.note {
            ui.colored_label(Palette::of(ui).accent, note);
            ui.add_space(8.0);
        }
    }

    fn form_page(&mut self, ui: &mut egui::Ui) -> Option<Request> {
        let heading = self.form.as_ref().map(|(status, _)| name(status).to_string()).unwrap_or_default();
        ui.heading(trf!("Status „{heading}“", "Status \"{heading}\""));
        ui.add_space(10.0);
        self.messages(ui);
        let (status, routing) = self.form.as_mut()?;
        let destinations = self.overview.as_ref().map(|o| o.destinations.as_slice()).unwrap_or_default();
        let reason = if !status.editable {
            Some(tr!("Diesen Status darf nur der Administrator ändern.", "Only the administrator may change this status."))
        } else if status.do_not_disturb {
            Some(tr!("In diesem Status gilt „Bitte nicht stören“. Weiterleitungen lassen sich dafür nicht einstellen.", "\"Do not disturb\" applies in this status. Forwarding cannot be set for it."))
        } else {
            None
        };
        if let Some(reason) = reason {
            ui.label(reason);
            ui.add_space(10.0);
        }
        ui.add_enabled_ui(reason.is_none() && !self.busy, |ui| {
            let phones: Vec<&Destination> = destinations.iter().filter(|d| d.ring_group).collect();
            ui.label(tr!("Meine Anrufe senden an", "Send my calls to"));
            egui::ComboBox::from_id_salt("send_to")
                .width(ui.available_width())
                .selected_text(match &routing.send_to {
                    SendTo::One(id) => destination_name(destinations, *id),
                    SendTo::RingGroup(_) => tr!("Meine Rufgruppe", "My ring group").into(),
                })
                .show_ui(ui, |ui| {
                    for id in std::iter::once(SYSTEM_DEFAULT).chain(destinations.iter().filter(|d| !d.ring_group).map(|d| d.id)) {
                        ui.selectable_value(&mut routing.send_to, SendTo::One(id), destination_name(destinations, id));
                    }
                    let grouped = matches!(routing.send_to, SendTo::RingGroup(_));
                    if !phones.is_empty() && ui.selectable_label(grouped, tr!("Meine Rufgruppe", "My ring group")).clicked() && !grouped {
                        let mut all: Vec<i64> = phones.iter().map(|d| d.id).collect();
                        all.sort_unstable();
                        routing.send_to = SendTo::RingGroup(all);
                    }
                });
            if let SendTo::RingGroup(ringing) = &mut routing.send_to {
                for phone in &phones {
                    let mut rings = ringing.contains(&phone.id);
                    if ui.checkbox(&mut rings, destination_name(destinations, phone.id)).changed() {
                        ringing.retain(|id| *id != phone.id);
                        if rings {
                            ringing.push(phone.id);
                            ringing.sort_unstable();
                        }
                    }
                }
                if ringing.is_empty() {
                    ui.label(egui::RichText::new(tr!("Mindestens ein Telefon muss klingeln.", "At least one phone has to ring.")).color(ui.visuals().error_fg_color).small());
                }
            }
            ui.add_space(10.0);
            let options: Vec<i64> = [SYSTEM_DEFAULT, CLIENT_DEFAULT].into_iter().chain(destinations.iter().filter(|d| d.forward).map(|d| d.id)).collect();
            picker(ui, tr!("Wenn ich telefoniere", "When I am on the phone"), "busy", &options, destinations, &mut routing.busy);
            picker(ui, tr!("Wenn ich nicht antworte", "If I do not answer"), "no_answer", &options, destinations, &mut routing.no_answer);
        });
        ui.add_space(6.0);
        let (mut save, mut cancel) = (false, false);
        ui.horizontal(|ui| {
            let changed = *routing != status.routing && routing.complete() && reason.is_none();
            let button = egui::Button::new(egui::RichText::new(tr!("Speichern", "Save")).color(egui::Color32::WHITE)).fill(theme::CONFIRM);
            save = ui.add_enabled(changed && !self.busy, button).clicked();
            cancel = ui.add_enabled(!self.busy, egui::Button::new(if reason.is_none() { tr!("Abbrechen", "Cancel") } else { tr!("Zurück", "Back") })).clicked();
            if self.busy {
                ui.add(egui::Spinner::new().size(16.0));
            }
        });
        if cancel {
            (self.form, self.error) = (None, None);
            return None;
        }
        if !save {
            return None;
        }
        let (id, routing) = (status.id.clone(), routing.clone());
        (self.busy, self.error, self.saved) = (true, None, Some((id.clone(), routing.clone())));
        Some(Request::Save { id, routing })
    }

    /// Made-up statuses for the demo mode.
    pub fn sample() -> Page {
        let destination = |id, label: &str, number: &str, ring_group| Destination { id, label: label.into(), number: number.into(), ring_group, forward: !ring_group };
        let status = |id: i64, name: &str, active, do_not_disturb, send_to, busy, no_answer| StatusSettings {
            id: id.into(),
            name: name.into(),
            from_teams: true,
            active,
            editable: true,
            do_not_disturb,
            routing: Routing { send_to, busy, no_answer },
        };
        let overview = Overview {
            destinations: vec![destination(11, "DeskPhone", "1234", true), destination(12, "SoftPhone", "8*1234", true), destination(13, "Voicemail", "5500", false), destination(14, "Mobil", "0170 1234567", false)],
            statuses: vec![
                status(1, "Available", true, false, SendTo::RingGroup(vec![11, 12]), 13, 14),
                status(2, "Busy", false, false, SendTo::One(13), 0, 0),
                status(3, "Do not disturb", false, true, SendTo::One(0), 0, 0),
                status(4, "Be right back", false, false, SendTo::RingGroup(vec![11]), 0, CLIENT_DEFAULT),
                status(5, "Away", false, false, SendTo::One(14), 13, 13),
                status(6, "Offline", false, false, SendTo::One(0), 0, 0),
            ],
            supported: true,
        };
        Page { overview: Some(overview), ..Page::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_whether_the_server_took_it() {
        let mut page = Page::sample();
        let overview = page.overview.clone().unwrap();
        let wanted = overview.statuses[0].routing.clone();
        // As wanted, then something else.
        for (index, note) in [(0, "gespeichert"), (1, "nicht genau")] {
            page.open(index);
            page.saved = Some((overview.statuses[index].id.clone(), wanted.clone()));
            page.busy = true;
            page.on_reply(Reply::Saved(Ok(())));
            assert!(page.form.is_none() && page.busy);
            page.on_reply(Reply::Loaded(Ok(overview.clone())));
            assert!(page.note.as_ref().unwrap().contains(note) && !page.busy, "{:?}", page.note);
        }
        // What was chosen stays if it could not be saved.
        page.open(1);
        page.on_reply(Reply::Saved(Err("aus".into())));
        assert!(page.form.is_some() && page.error.as_ref().unwrap().contains("aus"));
        assert_eq!(page.load(), Request::Load);
        assert!(page.form.is_none() && page.error.is_none() && page.busy && page.overview.is_some());
    }

    #[test]
    fn names_destinations() {
        let list = Page::sample().overview.unwrap().destinations;
        assert_eq!(send_to_name(&list, &SendTo::RingGroup(vec![11, 12])), "Rufgruppe: Tischtelefon (1234), Softphone (8*1234)");
        assert_eq!((destination_name(&list, 0).as_str(), destination_name(&list, 99).as_str()), ("PBX-Standard", "Unbekanntes Ziel"));
    }
}
