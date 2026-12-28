//! The phone page: number field, dial pad, suggestions and what is below the pad.

use std::time::Duration;

use eframe::egui;
use egui_material_icons::icons::{ICON_BACKSPACE, ICON_CALL};
use miphone::micollab::Contact;
use miphone::ua::{CallPhase, Command};
use miphone::{lang, tr, trf};

use crate::contacts::{dial_key, number_key};
use crate::history::{number_of, DayStats};
use crate::pet::Pet;
use crate::theme::{self, Palette, Sign, Tile};
use crate::widgets::{self, Widget};
use crate::{levels, App};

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
pub const KEY_GAP: f32 = 8.0;
/// Width of the dial pad, the number above it and the card of a call.
pub const PAD_WIDTH: f32 = 3.0 * KEY_SIZE.x + 2.0 * KEY_GAP;
const DIAL_HEIGHT: f32 = 56.0;
/// The widget below the dial pad: its distance from what is above it, and one call in it.
const WIDGET_GAP: f32 = 14.0;
const WIDGET_ROW: f32 = 25.0;

/// A contact offered for the number being dialled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub name: String,
    pub number: String,
}

/// At most this many contacts are offered while dialling.
pub const SUGGESTIONS_SHOWN: usize = 3;

/// The contacts with a number that begins with what was typed, at least three digits of it.
/// Of several contacts with the same number the first one counts.
pub fn suggestions<'a>(contacts: impl Iterator<Item = &'a Contact>, typed: &str) -> Vec<Suggestion> {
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

    pub fn phone_page(&mut self, ui: &mut egui::Ui) {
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
    pub fn rings(&self) -> bool {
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
