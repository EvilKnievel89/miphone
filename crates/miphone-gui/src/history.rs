//! The call history: its entries, its page and the sums of a day.

use std::time::Duration;

use eframe::egui;
use egui_material_icons::icons::{ICON_CALL, ICON_CALL_MADE, ICON_CALL_MISSED, ICON_CALL_RECEIVED, ICON_PERSON_ADD, ICON_PHONE_FORWARDED};
use egui_material_icons::{icon_text, MaterialIcon};
use miphone::store::{CallRecord, Store};
use miphone::{tr, trf};

use crate::calls::Tracked;
use crate::contacts::{number_key, ContactForm};
use crate::{theme, App, Page};

pub struct HistoryEntry {
    pub peer: String,
    pub incoming: bool,
    pub answered: bool,
    pub forwarded: bool,
    pub started: chrono::DateTime<chrono::Local>,
    pub duration: Option<Duration>,
}

/// How many calls of the stored history are shown.
pub const HISTORY_SHOWN: usize = 500;

impl HistoryEntry {
    pub fn from_record(r: CallRecord) -> HistoryEntry {
        let started = chrono::DateTime::from_timestamp(r.started, 0).unwrap_or_default().with_timezone(&chrono::Local);
        HistoryEntry { peer: r.peer, incoming: r.incoming, answered: r.answered, forwarded: r.forwarded, started, duration: r.duration_secs.map(Duration::from_secs) }
    }

    pub fn to_record(&self) -> CallRecord {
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
    pub fn kind(&self, ui: &egui::Ui) -> (MaterialIcon, &'static str, egui::Color32) {
        match (self.incoming, self.answered) {
            (true, true) => (ICON_CALL_RECEIVED, tr!("Eingehend", "Incoming"), ui.visuals().text_color()),
            (true, false) => (ICON_CALL_MISSED, tr!("Verpasst", "Missed"), ui.visuals().error_fg_color),
            (false, true) => (ICON_CALL_MADE, tr!("Ausgehend", "Outgoing"), ui.visuals().text_color()),
            (false, false) if self.forwarded => (ICON_PHONE_FORWARDED, tr!("Weitergeleitet", "Forwarded"), ui.visuals().text_color()),
            (false, false) => (ICON_CALL_MADE, tr!("Nicht erreicht", "Not reached"), ui.visuals().weak_text_color()),
        }
    }
}

impl App {
    /// Writes down a call that is over.
    pub fn add_to_history(&mut self, t: Tracked) {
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

    pub fn history_page(&mut self, ui: &mut egui::Ui) {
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
}

/// What the history tells about the calls of one day.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DayStats {
    /// Time spent in calls.
    pub talked: Duration,
    /// Incoming calls that were not taken.
    pub missed: usize,
    /// Outgoing calls that nobody took, without those handed over while they rang.
    pub unreached: usize,
    /// How many different numbers the user talked with.
    pub people: usize,
}

impl DayStats {
    pub fn of(history: &[HistoryEntry], day: chrono::NaiveDate) -> DayStats {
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

pub fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}

/// The number inside a display string like `Name (1234)`, or the string itself.
pub fn number_of(peer: &str) -> String {
    match (peer.rfind('('), peer.rfind(')')) {
        (Some(open), Some(close)) if open < close => peer[open + 1..close].to_string(),
        _ => peer.to_string(),
    }
}
