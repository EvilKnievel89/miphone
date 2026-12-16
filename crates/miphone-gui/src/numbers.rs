//! The page "My numbers": the user's own numbers to change and the preset ones to look at.

use eframe::egui;
use egui_material_icons::icon_text;
use egui_material_icons::icons::{ICON_DELETE, ICON_EDIT, ICON_REFRESH};
use miphone::numbers::{Entry, Number, Numbers, Origin};
use miphone::{tr, trf};

use crate::theme::{self, Palette};

/// What the page wants from the server.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Load,
    Add(Entry),
    Edit { id: serde_json::Value, entry: Entry },
    Delete(serde_json::Value),
}

pub enum Reply {
    Loaded(Result<Numbers, String>),
    /// A number was added, changed or deleted, or not.
    Changed(Result<(), String>),
}

/// What was asked for last, to compare with what the server then has.
enum Change {
    Saved(Entry),
    Deleted { id: serde_json::Value, name: String },
}

/// The number being added or changed.
struct Form {
    /// The number as it was; `None` for a new one.
    before: Option<Number>,
    entry: Entry,
}

#[derive(Default)]
pub struct Page {
    numbers: Option<Numbers>,
    /// A request is under way.
    busy: bool,
    error: Option<String>,
    note: Option<String>,
    form: Option<Form>,
    /// Deleting this one takes a second click.
    delete: Option<serde_json::Value>,
    change: Option<Change>,
}

fn name(number: &Number) -> &str {
    match (number.kind.as_str(), number.entry.label.as_str()) {
        (_, "DeskPhone") => tr!("Tischtelefon", "Desk phone"),
        (_, "SoftPhone") => "Softphone",
        ("PRG", "") => tr!("Weiteres Gerät der Rufgruppe", "Other device of the ring group"),
        (_, "") => tr!("Ohne Bezeichnung", "No name"),
        (_, label) => label,
    }
}

impl Page {
    /// Asks for the current state, as when the page is opened.
    pub fn load(&mut self) -> Request {
        *self = Page { numbers: self.numbers.take(), busy: true, ..Page::default() };
        Request::Load
    }

    /// The request could not be handed over.
    pub fn not_connected(&mut self) {
        (self.busy, self.change) = (false, None);
        self.error = Some(tr!("Keine Verbindung zum MiCollab-Server", "No connection to the MiCollab server").into());
    }

    pub fn on_reply(&mut self, reply: Reply) {
        match reply {
            // The list follows; the page stays busy until it is there.
            Reply::Changed(Ok(())) => self.form = None,
            Reply::Changed(Err(error)) => {
                self.busy = false;
                self.error = Some(match self.change.take() {
                    Some(Change::Deleted { name, .. }) => trf!("„{name}“ wurde nicht gelöscht: {error}", "\"{name}\" was not deleted: {error}"),
                    _ => trf!("Speichern fehlgeschlagen: {error}", "Saving failed: {error}"),
                });
            }
            Reply::Loaded(Ok(numbers)) => {
                (self.busy, self.error) = (false, None);
                self.note = self.change.take().map(|change| match change {
                    Change::Saved(entry) if numbers.list.iter().any(|n| n.entry == entry) => trf!("„{}“ ist gespeichert.", "\"{}\" is saved.", entry.label),
                    Change::Saved(entry) => trf!(
                        "Der Server hat „{}“ nicht genau so übernommen. Bitte die Angaben unten prüfen.",
                        "The server did not take \"{}\" over exactly. Please check what it says below.",
                        entry.label
                    ),
                    Change::Deleted { id, name } if numbers.list.iter().any(|n| n.id == id) => trf!("„{name}“ steht noch auf dem Server.", "\"{name}\" is still on the server."),
                    Change::Deleted { name, .. } => trf!("„{name}“ ist gelöscht.", "\"{name}\" is deleted."),
                });
                self.numbers = Some(numbers);
            }
            Reply::Loaded(Err(error)) => {
                self.busy = false;
                self.error = Some(match self.change.take() {
                    Some(_) => trf!("Geändert, aber der neue Stand konnte nicht geladen werden: {error}", "Changed, but the new state could not be loaded: {error}"),
                    None => error,
                });
            }
        }
    }

    /// Opens the form for a new number or, by its place in the list, for one that is there.
    pub fn open(&mut self, index: Option<usize>) {
        (self.note, self.error, self.delete) = (None, None, None);
        let before = index.and_then(|index| self.numbers.as_ref()?.list.get(index)).cloned();
        self.form = Some(Form { entry: before.as_ref().map(|n| n.entry.clone()).unwrap_or_default(), before });
    }

    fn request(&mut self, change: Change, request: Request) -> Option<Request> {
        (self.busy, self.error, self.note, self.delete) = (true, None, None, None);
        self.change = Some(change);
        Some(request)
    }

    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<Request> {
        if self.form.is_some() { self.form_page(ui) } else { self.list(ui) }
    }

    fn list(&mut self, ui: &mut egui::Ui) -> Option<Request> {
        let (mut reload, mut open, mut delete) = (false, None, None);
        let changeable = !self.busy && self.numbers.as_ref().is_some_and(|numbers| numbers.supported);
        ui.horizontal(|ui| {
            ui.heading(tr!("Meine Nummern", "My numbers"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.busy {
                    ui.add(egui::Spinner::new().size(16.0));
                } else {
                    reload = ui.button(icon_text(ICON_REFRESH)).on_hover_text(tr!("Neu laden", "Load again")).clicked();
                }
                if ui.add_enabled(changeable, egui::Button::new(tr!("Hinzufügen", "Add"))).clicked() {
                    open = Some(None);
                }
            });
        });
        let intro = tr!(
            "Eigene Nummern können unter „Status verwalten“ das Ziel deiner Anrufe sein. Sie liegen auf dem Server und gelten damit auch in MiCollab.",
            "Your own numbers can be the destination of your calls under \"Manage status\". They are kept on the server and so are the same in MiCollab."
        );
        ui.label(egui::RichText::new(intro).weak().small());
        ui.add_space(8.0);
        self.messages(ui);
        if reload {
            return Some(self.load());
        }
        let numbers = self.numbers.as_ref()?;
        if !numbers.supported {
            ui.label(tr!("Bei dieser Telefonanlage lassen sich die Nummern nur im MiCollab-Client ändern.", "With this telephone system the numbers can only be changed in the MiCollab client."));
            ui.add_space(8.0);
        }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for (own, title) in [(true, tr!("Eigene", "Your own")), (false, tr!("Vorgegeben", "Preset"))] {
                ui.label(egui::RichText::new(title).small().color(Palette::of(ui).accent));
                ui.add_space(4.0);
                let mut rows = numbers.list.iter().enumerate().filter(|(_, n)| (n.origin == Origin::Own) == own).peekable();
                if rows.peek().is_none() {
                    ui.label(egui::RichText::new(if own { tr!("Noch keine eigene Nummer angelegt.", "No number of your own yet.") } else { tr!("Keine", "None") }).weak());
                }
                for (index, number) in rows {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            // Deleting takes a second click on the same button.
                            if own && self.delete.as_ref() == Some(&number.id) {
                                if ui.add_enabled(changeable, egui::Button::new(tr!("Wirklich löschen?", "Really delete?"))).clicked() {
                                    delete = Some((index, true));
                                }
                            } else if own {
                                if action(ui, changeable, ICON_DELETE, tr!("Löschen", "Delete"), &trf!("{} löschen", "Delete {}", name(number))) {
                                    delete = Some((index, false));
                                }
                                if action(ui, changeable, ICON_EDIT, tr!("Bearbeiten", "Edit"), &trf!("{} bearbeiten", "Edit {}", name(number))) {
                                    open = Some(Some(index));
                                }
                            }
                            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.add(egui::Label::new(theme::bold(name(number))).truncate());
                                ui.add(egui::Label::new(egui::RichText::new(&number.entry.number).monospace()).truncate());
                                ui.add(egui::Label::new(egui::RichText::new(facts(number)).small().weak()).truncate());
                            });
                        });
                    });
                    ui.separator();
                }
                ui.add_space(10.0);
            }
        });
        if let Some(index) = open {
            self.open(index);
        }
        let (index, sure) = delete?;
        let number = self.numbers.as_ref()?.list.get(index)?.clone();
        if !sure {
            self.delete = Some(number.id);
            return None;
        }
        self.request(Change::Deleted { id: number.id.clone(), name: name(&number).to_string() }, Request::Delete(number.id))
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
        let new = self.form.as_ref().is_some_and(|form| form.before.is_none());
        ui.heading(if new { tr!("Neue Nummer", "New number") } else { tr!("Nummer bearbeiten", "Edit number") });
        ui.add_space(10.0);
        self.messages(ui);
        let Form { before, entry } = self.form.as_mut()?;
        let known = before.as_ref().map(|n| n.entry.clone()).unwrap_or_default();
        ui.add_enabled_ui(!self.busy, |ui| {
            let width = ui.available_width();
            ui.label(tr!("Bezeichnung", "Name"));
            ui.add(egui::TextEdit::singleline(&mut entry.label).hint_text(tr!("z. B. Mobil", "e.g. Mobile")).desired_width(width));
            ui.add_space(10.0);
            ui.label(tr!("Nummer", "Number"));
            ui.add(egui::TextEdit::singleline(&mut entry.number).hint_text("0170 1234567").desired_width(width));
            let wrong = !entry.number.trim().is_empty() && Entry { label: "x".into(), ..entry.clone() }.checked(&known.number).is_none();
            let hint = egui::RichText::new(tr!("Nur Ziffern, # und *. Statt + am Anfang 00 schreiben.", "Only digits, # and *. Write 00 instead of a + at the start.")).small();
            ui.label(if wrong { hint.color(ui.visuals().error_fg_color) } else { hint.weak() });
            ui.add_space(10.0);
            ui.checkbox(&mut entry.published, tr!("Veröffentlichen", "Publish"));
            ui.label(egui::RichText::new(tr!("Kollegen sehen die Nummer in deinem Kontakt.", "Colleagues see the number in your contact.")).weak().small());
            ui.add_space(6.0);
            ui.checkbox(&mut entry.from_outside, tr!("Durchwahl von außen (DID)", "Number for calls from outside (DID)"));
            ui.label(egui::RichText::new(tr!("Anrufe lassen sich dann nicht an diese Nummer senden.", "Calls cannot be sent to this number then.")).weak().small());
        });
        ui.add_space(14.0);
        let ready = entry.checked(&known.number).filter(|entry| *entry != known);
        let (mut save, mut cancel) = (false, false);
        ui.horizontal(|ui| {
            let button = egui::Button::new(egui::RichText::new(tr!("Speichern", "Save")).color(egui::Color32::WHITE)).fill(theme::CONFIRM);
            save = ui.add_enabled(ready.is_some() && !self.busy, button).clicked();
            cancel = ui.add_enabled(!self.busy, egui::Button::new(tr!("Abbrechen", "Cancel"))).clicked();
            if self.busy {
                ui.add(egui::Spinner::new().size(16.0));
            }
        });
        if cancel {
            (self.form, self.error) = (None, None);
            return None;
        }
        let entry = ready.filter(|_| save)?;
        let request = match before {
            Some(number) => Request::Edit { id: number.id.clone(), entry: entry.clone() },
            None => Request::Add(entry.clone()),
        };
        self.request(Change::Saved(entry), request)
    }

    /// Made-up numbers for the demo mode.
    pub fn sample() -> Page {
        let number = |id: i64, kind: &str, origin, label: &str, number: &str, published, from_outside| Number {
            id: id.into(),
            kind: kind.into(),
            origin,
            entry: Entry { label: label.into(), number: number.into(), published, from_outside },
        };
        let list = vec![
            number(11, "DeskPhone", Origin::System, "DeskPhone", "1234", true, false),
            number(12, "SoftPhone", Origin::System, "SoftPhone", "8*1234", false, false),
            number(13, "Voicemail", Origin::System, "Voicemail", "5500", false, false),
            number(14, "", Origin::Directory, "Mobil", "+49 170 1234567", true, false),
            number(15, "", Origin::Directory, "Durchwahl", "+49 30 1111234", true, true),
            number(16, "", Origin::Own, "Homeoffice", "0301112223", false, false),
            number(17, "", Origin::Own, "Werkstatt", "1002", true, false),
        ];
        Page { numbers: Some(Numbers { list, supported: true }), ..Page::default() }
    }
}

/// A button with an icon; `label` says what it does for a screen reader.
fn action(ui: &mut egui::Ui, enabled: bool, icon: egui_material_icons::MaterialIcon, hint: &str, label: &str) -> bool {
    let button = ui.add_enabled(enabled, egui::Button::new(icon_text(icon)));
    button.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, enabled, label));
    button.on_hover_text(hint).clicked()
}

/// Where a number comes from and what applies to it, in one line.
fn facts(number: &Number) -> String {
    let mut facts = match number.origin {
        Origin::Own => vec![],
        Origin::Directory => vec![tr!("Firmenverzeichnis", "Company directory")],
        Origin::System => vec![tr!("Telefonanlage", "Telephone system")],
    };
    if number.entry.from_outside {
        facts.push(tr!("Durchwahl von außen", "For calls from outside"));
    }
    facts.push(if number.entry.published { tr!("veröffentlicht", "published") } else { tr!("nicht veröffentlicht", "not published") });
    facts.join("  ·  ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws the page a few times and, if given, clicks on the n-th place with this text.
    fn draw(page: &mut Page, click: Option<(&str, usize)>) -> (Vec<String>, Option<Request>) {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut at, mut request, mut shown) = (egui::Pos2::ZERO, None, Vec::new());
        for step in 0..5 {
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            let events = match step {
                2 if click.is_some() => vec![egui::Event::PointerMoved(at)],
                3 if click.is_some() => vec![button(true)],
                4 if click.is_some() => vec![button(false)],
                _ => vec![],
            };
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(440.0, 900.0));
            let input = egui::RawInput { screen_rect: Some(screen), time: Some(step as f64 * 0.1), events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                let wanted = egui::CentralPanel::default().show(ui, |ui| page.show(ui)).inner;
                request = request.take().or(wanted);
            });
            output.textures_delta.clear();
            let texts = output.shapes.iter().filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(shape) => Some((shape.galley.text().to_string(), shape.visual_bounding_rect().center())),
                _ => None,
            });
            let texts: Vec<_> = texts.collect();
            if step < 3 && let Some((text, nth)) = click {
                at = texts.iter().filter(|(shown, _)| shown == text).nth(nth).unwrap_or_else(|| panic!("{text:?} is not shown")).1;
            }
            shown = texts.into_iter().map(|(text, _)| text).collect();
        }
        (shown, request)
    }

    #[test]
    fn only_own_numbers_can_be_changed() {
        let mut page = Page::sample();
        let (shown, _) = draw(&mut page, None);
        let count = |text: &str| shown.iter().filter(|shown| *shown == text).count();
        assert_eq!((count(ICON_EDIT.codepoint), count(ICON_DELETE.codepoint)), (2, 2));
        for text in ["Homeoffice", "Werkstatt", "Mobil", "Voicemail", "8*1234"] {
            assert_eq!(count(text), 1, "{text}");
        }
        // A telephone system not known here: nothing can be changed.
        page.numbers.as_mut().unwrap().supported = false;
        draw(&mut page, Some((ICON_EDIT.codepoint, 0)));
        draw(&mut page, Some((tr!("Hinzufügen", "Add"), 0)));
        assert!(page.form.is_none());
    }

    #[test]
    fn deletes_after_a_second_click() {
        let mut page = Page::sample();
        assert_eq!(draw(&mut page, Some((ICON_DELETE.codepoint, 1))).1, None);
        assert_eq!(draw(&mut page, Some((tr!("Wirklich löschen?", "Really delete?"), 0))).1, Some(Request::Delete(17.into())));
        assert!(page.busy);
        page.on_reply(Reply::Changed(Err("verwendet".into())));
        assert!(!page.busy && page.error.as_ref().unwrap().contains("Werkstatt"));
        // The list tells whether it is really gone.
        let mut left = page.numbers.clone().unwrap();
        for (gone, note) in [(false, tr!("steht noch", "still")), (true, tr!("ist gelöscht", "is deleted"))] {
            left.list.retain(|n| !gone || n.id != 17);
            page.change = Some(Change::Deleted { id: 17.into(), name: "Werkstatt".into() });
            page.on_reply(Reply::Changed(Ok(())));
            page.on_reply(Reply::Loaded(Ok(left.clone())));
            assert!(page.note.as_ref().unwrap().contains(note), "{:?}", page.note);
        }
    }

    #[test]
    fn adds_and_edits() {
        let save = Some((tr!("Speichern", "Save"), 0));
        let mut page = Page::sample();
        draw(&mut page, Some((tr!("Hinzufügen", "Add"), 0)));
        assert_eq!(draw(&mut page, save).1, None, "nothing typed yet");
        let typed = |page: &mut Page, label: &str, number: &str| {
            let entry = &mut page.form.as_mut().unwrap().entry;
            (entry.label, entry.number) = (label.into(), number.into());
        };
        typed(&mut page, "Mobil", "+49170");
        assert_eq!(draw(&mut page, save).1, None);
        typed(&mut page, "Mobil", "0170 123");
        let wanted = Entry { label: "Mobil".into(), number: "0170123".into(), ..Entry::default() };
        assert_eq!(draw(&mut page, save).1, Some(Request::Add(wanted.clone())));
        // What was typed stays if it could not be saved.
        page.on_reply(Reply::Changed(Err("gibt es schon".into())));
        assert!(page.form.is_some() && page.error.as_ref().unwrap().contains("gibt es schon"));
        assert!(draw(&mut page, save).1.is_some());
        page.on_reply(Reply::Changed(Ok(())));
        assert!(page.form.is_none() && page.busy);
        let mut numbers = page.numbers.clone().unwrap();
        numbers.list.push(Number { id: 18.into(), kind: String::new(), origin: Origin::Own, entry: wanted });
        page.on_reply(Reply::Loaded(Ok(numbers)));
        assert!(page.note.as_ref().unwrap().contains(tr!("ist gespeichert", "is saved")) && !page.busy);

        draw(&mut page, Some((ICON_EDIT.codepoint, 0)));
        assert_eq!(draw(&mut page, save).1, None, "nothing changed");
        draw(&mut page, Some((tr!("Veröffentlichen", "Publish"), 0)));
        let Some(Request::Edit { id, entry }) = draw(&mut page, save).1 else { panic!("no request") };
        assert_eq!((id, entry.label.as_str(), entry.published), (16.into(), "Homeoffice", true));
    }
}
