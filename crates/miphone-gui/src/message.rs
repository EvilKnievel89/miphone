//! The user's personal message below their name: a short text that colleagues see in their
//! contact lists. A click on it opens a field, a button beside it deletes it.

use eframe::egui;
use egui_material_icons::icons::ICON_CLOSE;
use miphone::{tr, trf};

use crate::theme::{self, Palette};

/// Where the text begins: below the user's name, beside the status dot.
const INDENT: f32 = 18.0;
const BUTTON: f32 = 20.0;

#[derive(Default)]
pub struct OwnMessage {
    /// The message on the server; `None` until it has told.
    text: Option<String>,
    /// What the server had before the change that is on its way to it.
    before: Option<String>,
    draft: Option<Draft>,
}

struct Draft {
    text: String,
    /// The message when the field was opened. A field left as it was changes nothing, even if
    /// the message was changed in another client meanwhile.
    opened_with: String,
    has_focus: bool,
}

impl OwnMessage {
    /// The message as the server reports it. A notification may leave it out.
    pub fn on_server(&mut self, text: Option<String>) {
        if text.is_some() {
            (self.text, self.before) = (text, None);
        }
    }

    /// The server did not take the last change.
    pub fn on_refused(&mut self) {
        if self.before.is_some() {
            self.text = self.before.take();
        }
    }

    pub fn known(&self) -> bool {
        self.text.is_some()
    }

    #[cfg(test)]
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }

    /// Opens the field, as a click on the message does.
    pub fn edit(&mut self) {
        let text = self.text.clone().unwrap_or_default();
        self.draft = Some(Draft { opened_with: text.clone(), text, has_focus: false });
    }

    /// Draws the line in `rect`. Returns the new message to send to the server, empty to
    /// delete it.
    pub fn show(&mut self, ui: &mut egui::Ui, rect: egui::Rect) -> Option<String> {
        let current = self.text.clone()?;
        let wanted = if self.draft.is_some() { self.field(ui, rect) } else { self.line(ui, rect, &current) };
        let wanted = wanted.map(|text| miphone::micollab::one_line(&text)).filter(|text| *text != current)?;
        // Shown at once; the next message from the server confirms or corrects it.
        self.before.get_or_insert(current);
        self.text = Some(wanted.clone());
        Some(wanted)
    }

    fn line(&mut self, ui: &mut egui::Ui, rect: egui::Rect, current: &str) -> Option<String> {
        let palette = Palette::of(ui);
        let (shown, colour) = if current.is_empty() { (tr!("Nachricht eingeben ...", "Enter a message ..."), palette.muted) } else { (current, palette.soft) };
        let button = if current.is_empty() { 0.0 } else { BUTTON };
        let text = egui::WidgetText::from(egui::RichText::new(shown).size(11.0).color(colour)).into_galley(ui, Some(egui::TextWrapMode::Truncate), rect.width() - INDENT - button, egui::TextStyle::Small);
        let area = egui::Rect::from_min_size(rect.min, egui::vec2(INDENT + text.size().x, rect.height()));
        let label = tr!("Persönliche Nachricht", "Personal message");
        let response = ui.interact(area, ui.scope_id().with("own_message"), egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{label}: {current}")));
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(area.with_min_x(rect.left() + INDENT).expand2(egui::vec2(4.0, 0.0)), theme::RADIUS, palette.surface_hovered);
        }
        ui.painter().galley(egui::pos2(rect.left() + INDENT, rect.center().y - text.size().y / 2.0), text, colour);
        let hint = tr!("Sehen andere in ihrer Kontaktliste. Zum Ändern klicken.", "Others see it in their contact list. Click to change it.");
        let hover = if current.is_empty() { format!("{label}\n{hint}") } else { format!("{current}\n\n{label}. {hint}") };
        if response.on_hover_text(hover).on_hover_cursor(egui::CursorIcon::Text).clicked() {
            self.edit();
        }
        if current.is_empty() {
            return None;
        }

        let key = egui::Rect::from_center_size(egui::pos2(area.right() + BUTTON / 2.0 + 2.0, rect.center().y), egui::Vec2::splat(BUTTON - 2.0));
        let label = tr!("Nachricht löschen", "Delete the message");
        let delete = ui.interact(key, ui.scope_id().with("delete_message"), egui::Sense::click()).on_hover_text(label);
        delete.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        let marked = delete.hovered() || delete.has_focus();
        theme::icon_at(ui, key.center(), ICON_CLOSE, 12.0, if marked { palette.accent } else { palette.muted });
        delete.clicked().then(String::new)
    }

    /// The field: Enter or a click elsewhere saves, Escape leaves the message as it was.
    fn field(&mut self, ui: &mut egui::Ui, rect: egui::Rect) -> Option<String> {
        let palette = Palette::of(ui);
        let draft = self.draft.as_mut()?;
        let id = ui.scope_id().with("message_field");
        // Taken away here, because Enter on the phone page places a call.
        let enter = ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let area = rect.with_min_x(rect.left() + INDENT - 6.0);
        ui.painter().rect(area, theme::RADIUS, palette.field, egui::Stroke::new(1.0, palette.accent), egui::StrokeKind::Inside);
        let inner = area.shrink2(egui::vec2(6.0, 1.0));
        let edit = egui::TextEdit::singleline(&mut draft.text)
            .id(id)
            .hint_text(egui::RichText::new(tr!("Kurze Nachricht", "A short message")).size(11.0).color(palette.muted))
            .font(egui::FontId::proportional(11.0))
            .text_color(palette.strong)
            .align(egui::Align2::LEFT_CENTER)
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::ZERO)
            .desired_width(inner.width())
            .min_size(inner.size());
        let field = ui.place(inner, edit);
        if !draft.has_focus {
            draft.has_focus = true;
            field.request_focus();
            return None;
        }
        let cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if enter {
            field.surrender_focus();
            // Digits that came together with Enter belong to the message, not to the dial pad.
            ui.input_mut(|i| i.events.retain(|event| !matches!(event, egui::Event::Text(_))));
        // Not `field.has_focus()`: that is also false while another program is in use, and a
        // message half written is not to be sent then.
        } else if !cancel && ui.memory(|m| m.has_focus(id)) {
            return None;
        }
        let draft = self.draft.take()?;
        (!cancel && draft.text != draft.opened_with).then_some(draft.text)
    }
}

/// The message of a contact in one line; the whole text is shown under the pointer.
pub fn of_contact(ui: &mut egui::Ui, text: &str, width: f32) {
    let colour = Palette::of(ui).muted;
    ui.scope(|ui| {
        ui.set_max_width(width.max(0.0));
        ui.add(egui::Label::new(egui::RichText::new(text).small().color(colour)).truncate().show_tooltip_when_elided(false)).on_hover_text(trf!("Persönliche Nachricht:\n{text}", "Personal message:\n{text}"));
    });
}
