//! Contacts of the directory, the external address books and the user: their page, their form
//! and how names are found for numbers.

use std::time::Duration;

use eframe::egui;
use egui_material_icons::icons::{ICON_ADD, ICON_CALL, ICON_EDIT, ICON_FILTER_ALT, ICON_PUBLIC, ICON_REFRESH};
use egui_material_icons::icon_text;
use miphone::micollab::{self, Contact};
use miphone::store::{DirectoryCache, PictureCache};
use miphone::wsp::{self, Indicator};
use miphone::{carddav, lang, tr, trf};

use crate::mark::{self, Mark};
use crate::theme::{self, Palette};
use crate::{message, pictures, App, Page};

/// Which contacts the contact page lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactTab {
    /// The corporate directory from the server.
    Company,
    /// The contacts the user created, stored on this computer only.
    Own,
}

/// Kinds of number an own contact can have, in the order of the form. Contacts are stored
/// with these names, whatever the language; `phone_label` gives the name to show.
const OWN_PHONE_LABELS: [&str; 3] = ["Geschäftlich", "Mobil", "Privat"];

/// The kind of a number as shown to the user. Kinds the server names come as they are.
fn phone_label(label: &str) -> &str {
    if lang::german() {
        return label;
    }
    match label {
        "Geschäftlich" => "Business",
        "Mobil" => "Mobile",
        "Privat" => "Home",
        other => other,
    }
}

/// The form for creating or changing one of the user's own contacts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContactForm {
    /// Id of the contact being changed; empty for a new one.
    pub id: String,
    pub first_name: String,
    pub last_name: String,
    pub company: String,
    pub department: String,
    pub email: String,
    /// Numbers in the order of `OWN_PHONE_LABELS`.
    pub numbers: [String; 3],
    /// The delete button was clicked once and asks for a second click.
    pub confirm_delete: bool,
}

impl ContactForm {
    pub fn edit(contact: &Contact) -> ContactForm {
        let mut numbers: [String; 3] = Default::default();
        for phone in &contact.phones {
            // A number of a kind the form does not know takes the first free field.
            let own_kind = OWN_PHONE_LABELS.iter().position(|label| *label == phone.label).filter(|i| numbers[*i].is_empty());
            if let Some(index) = own_kind.or_else(|| numbers.iter().position(String::is_empty)) {
                numbers[index] = phone.number.clone();
            }
        }
        ContactForm {
            id: contact.id.clone(),
            first_name: contact.first_name.clone(),
            last_name: contact.last_name.clone(),
            company: contact.company.clone(),
            department: contact.department.clone(),
            email: contact.email.clone(),
            numbers,
            confirm_delete: false,
        }
    }

    /// An empty form for a number that is not in the contacts yet.
    pub fn for_number(number: &str) -> ContactForm {
        let mut form = ContactForm::default();
        // German mobile numbers start with 015, 016 or 017; everything else counts as business.
        let mobile = ["015", "016", "017"].iter().any(|prefix| number_key(number).starts_with(prefix));
        form.numbers[if mobile { 1 } else { 0 }] = number.trim().to_string();
        form
    }

    /// A contact needs a name to be found in the list.
    pub fn complete(&self) -> bool {
        !self.first_name.trim().is_empty() || !self.last_name.trim().is_empty()
    }

    pub fn contact(&self) -> Contact {
        let phones = OWN_PHONE_LABELS
            .iter()
            .zip(&self.numbers)
            .filter(|(_, number)| !number.trim().is_empty())
            .map(|(label, number)| micollab::Phone { number: number.trim().to_string(), label: (*label).to_string() })
            .collect();
        Contact {
            id: self.id.clone(),
            first_name: self.first_name.trim().to_string(),
            last_name: self.last_name.trim().to_string(),
            company: self.company.trim().to_string(),
            department: self.department.trim().to_string(),
            email: self.email.trim().to_string(),
            phones,
            presence_id: None,
            picture: None,
        }
    }
}

/// At most this many contacts are listed at once; a search narrows it down.
const CONTACTS_SHOWN: usize = 200;
/// Presence is watched for the first rows of the list only.
const PRESENCE_WATCHED: usize = 60;

/// The digits of a number as they would be dialled, to compare numbers written differently.
pub fn dial_key(number: &str) -> String {
    number.chars().filter(|c| c.is_ascii_digit() || *c == '+').collect()
}

/// Country code of the numbers the telephone system treats as national.
const COUNTRY_CODE: &str = "49";

/// A number in the one form used to compare it with others. Depending on its
/// configuration the telephone system reports the same national number as `+49 170 ...`,
/// `0049 170 ...` or `00170 ...` (outside line and national prefix), and contacts are
/// written in any of these or simply as `0170 ...`; all become `0170...`.
pub fn number_key(number: &str) -> String {
    let digits = dial_key(number);
    let national = digits
        .strip_prefix(&format!("+{COUNTRY_CODE}"))
        .or_else(|| digits.strip_prefix(&format!("00{COUNTRY_CODE}")))
        .or_else(|| digits.strip_prefix("00"));
    match national {
        Some(rest) if !rest.is_empty() => format!("0{}", rest.trim_start_matches('0')),
        _ => digits,
    }
}

/// Sorts by the name part that is shown first, then by the other one.
pub fn sort_contacts(contacts: &mut [Contact], last_name_first: bool) {
    contacts.sort_by_cached_key(|c| {
        let (first, last) = (c.first_name.trim().to_lowercase(), c.last_name.trim().to_lowercase());
        if last_name_first {
            (last, first)
        } else {
            (first, last)
        }
    });
}

pub fn contact_matches(contact: &Contact, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    // Digits typed are looked for in the numbers as written and in their common form.
    let (digits, key) = (dial_key(needle), number_key(needle));
    [&contact.first_name, &contact.last_name, &contact.company, &contact.department, &contact.email].iter().any(|f| f.to_lowercase().contains(needle))
        || contact.name().to_lowercase().contains(needle)
        || contact.name_last_first().to_lowercase().contains(needle)
        || (!digits.is_empty() && contact.phones.iter().any(|p| dial_key(&p.number).contains(&digits) || number_key(&p.number).contains(&key)))
}

/// The picture of a contact or else the initials on a small card and, if given, the mark of
/// the status in its corner, with a sign if `signs` is set.
fn avatar_widget(ui: &mut egui::Ui, size: f32, photo: Option<&pictures::Photo>, text: &str, mark: Option<Mark>, signs: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let palette = Palette::of(ui);
    let painter = ui.painter();
    if let Some(photo) = photo {
        photo.paint(ui, rect, theme::RADIUS);
    } else {
        painter.rect_filled(rect, theme::RADIUS, palette.accent_tint);
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(size * 0.38), palette.accent);
    }
    if let Some(mark) = mark {
        // A ring in the background colour separates the mark from the avatar.
        let centre = rect.right_bottom() - egui::vec2(size * 0.1, size * 0.1);
        if signs {
            painter.circle_filled(centre, mark::RADIUS + 1.5, ui.visuals().panel_fill);
            mark.draw_sign(ui, centre);
        } else {
            painter.circle_filled(centre, size * 0.2, ui.visuals().panel_fill);
            mark.dot(ui, centre, size * 0.145);
        }
    }
    response
}

/// Marks the avatar of a contact from the phone book as one from outside: a small globe in
/// the corner where the others have their status dot.
fn external_badge(ui: &egui::Ui, avatar: egui::Rect) {
    let size = avatar.width();
    let centre = avatar.right_bottom() - egui::vec2(size * 0.1, size * 0.1);
    ui.painter().circle_filled(centre, size * 0.22, ui.visuals().panel_fill);
    theme::icon_at(ui, centre, ICON_PUBLIC, size * 0.44, ui.visuals().text_color());
}

impl App {
    /// Identifies the account a cached directory belongs to.
    pub fn directory_owner(&self) -> String {
        format!("{}|{}", self.login.server.trim().to_lowercase(), self.login.user.trim().to_lowercase())
    }

    /// Replaces the directory, keeping it sorted and the number lookup up to date.
    pub fn set_contacts(&mut self, mut contacts: Vec<Contact>) {
        sort_contacts(&mut contacts, self.last_name_first);
        self.contacts = contacts;
        self.rebuild_names();
    }

    /// Replaces the user's own contacts, keeping them sorted and the number lookup up to date.
    pub fn set_own_contacts(&mut self, mut contacts: Vec<Contact>) {
        sort_contacts(&mut contacts, self.last_name_first);
        self.own_contacts = contacts;
        self.rebuild_names();
    }

    /// Replaces the phone book, keeping it sorted and the number lookup up to date.
    pub fn set_phone_book(&mut self, mut contacts: Vec<Contact>) {
        sort_contacts(&mut contacts, self.last_name_first);
        self.phone_book = contacts;
        self.rebuild_names();
    }

    /// Rebuilds the lookup of names by number. A number in several lists is named by the
    /// user's own contact, then by the directory, then by the phone book.
    pub fn rebuild_names(&mut self) {
        self.suggestions = None;
        self.names_by_number = self
            .phone_book
            .iter()
            .chain(&self.contacts)
            .chain(&self.own_contacts)
            .filter(|c| !c.name().is_empty())
            .flat_map(|c| c.phones.iter().map(|p| (number_key(&p.number), c.name())))
            .filter(|(key, _)| !key.is_empty())
            .collect();
        // Of several contacts with the same number the one whose name is shown counts, even if
        // it has no picture: the name must not go with the picture of somebody else.
        self.pictures_by_number.clear();
        for contact in self.contacts.iter().filter(|c| !c.name().is_empty()) {
            for key in contact.phones.iter().map(|p| number_key(&p.number)).filter(|key| !key.is_empty()) {
                match &contact.picture {
                    Some(link) => self.pictures_by_number.insert(key, (contact.id.clone(), link.clone())),
                    None => self.pictures_by_number.remove(&key),
                };
            }
        }
    }

    /// Stores the pictures that came since the last time.
    pub fn save_pictures(&mut self) {
        if let Some(pictures) = self.pictures.to_save(&self.contacts) {
            let cache = PictureCache { owner: self.directory_owner(), pictures };
            if let Some(Err(e)) = self.store.as_ref().map(|s| s.save_pictures(&cache)) {
                self.status_line = format!("{e:#}");
            }
        }
    }

    /// Stores the contact of the form and closes it; on failure the form stays open.
    fn save_contact_form(&mut self) {
        let Some(form) = &self.contact_form else { return };
        let mut contact = form.contact();
        self.ensure_store();
        match &self.store {
            Some(store) => {
                if let Err(e) = store.save_own_contact(&mut contact) {
                    self.status_line = trf!("Kontakt konnte nicht gespeichert werden: {e:#}", "The contact could not be saved: {e:#}");
                    return;
                }
            }
            // Without a store the contact lives until the program ends.
            None if contact.id.is_empty() => contact.id = format!("unsaved-{}", chrono::Local::now().timestamp_micros()),
            None => {}
        }
        let mut contacts = std::mem::take(&mut self.own_contacts);
        contacts.retain(|c| c.id != contact.id);
        contacts.push(contact);
        self.set_own_contacts(contacts);
        self.contact_form = None;
        self.contact_tab = ContactTab::Own;
    }

    /// Deletes the contact of the form and closes it; on failure the form stays open.
    fn delete_contact_form(&mut self) {
        let Some(id) = self.contact_form.as_ref().map(|form| form.id.clone()) else { return };
        self.ensure_store();
        if let Some(Err(e)) = self.store.as_ref().map(|s| s.delete_own_contact(&id)) {
            self.status_line = trf!("Kontakt konnte nicht gelöscht werden: {e:#}", "The contact could not be deleted: {e:#}");
            return;
        }
        let mut contacts = std::mem::take(&mut self.own_contacts);
        contacts.retain(|c| c.id != id);
        self.set_own_contacts(contacts);
        self.contact_form = None;
    }

    /// Applies the result of a directory sync and stores it encrypted.
    pub fn merge_directory(&mut self, changed: Vec<Contact>, deleted: Vec<String>, timestamp: serde_json::Value, full: bool) {
        let mut contacts = if full { Vec::new() } else { std::mem::take(&mut self.contacts) };
        contacts.retain(|c| !deleted.contains(&c.id) && !changed.iter().any(|n| n.id == c.id));
        contacts.extend(changed);
        self.set_contacts(contacts);
        self.directory_timestamp = timestamp;
        self.directory_loading = false;
        self.ensure_store();
        let cache = DirectoryCache { owner: self.directory_owner(), timestamp: self.directory_timestamp.clone(), contacts: self.contacts.clone(), with_pictures: true };
        if let Some(Err(e)) = self.store.as_ref().map(|s| s.save_directory(&cache)) {
            self.status_line = trf!("Verzeichnis konnte nicht gespeichert werden: {e:#}", "The directory could not be saved: {e:#}");
        }
    }

    /// A caller or callee as shown to the user: with the name from the directory if the
    /// server gave only a number.
    pub fn named(&self, peer: &str) -> String {
        if peer.contains('(') {
            return peer.to_string(); // already "Name (number)"
        }
        match self.names_by_number.get(&number_key(peer)) {
            Some(name) => format!("{name} ({peer})"),
            None => peer.to_string(),
        }
    }

    /// Whether this is a number that no contact has. A caller without a number is not one.
    pub fn unknown_number(&self, number: &str) -> bool {
        let key = number_key(number);
        key.chars().any(|c| c.is_ascii_digit()) && !self.names_by_number.contains_key(&key)
    }

    /// The small window over the page that offers to save the number of the last caller.
    pub fn save_offer_window(&mut self, ctx: &egui::Context) {
        let Some(number) = self.save_offer.clone() else { return };
        // Saved in the meantime, by hand or by a directory sync: nothing left to offer.
        if !self.unknown_number(&number) {
            self.save_offer = None;
            return;
        }
        let (mut save, mut dismiss) = (false, false);
        egui::Window::new(tr!("Nummer speichern?", "Save number?"))
            .collapsible(false)
            .resizable(false)
            .default_width(210.0)
            .anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -36.0])
            .show(ctx, |ui| {
                ui.label(theme::bold(&number));
                ui.label(tr!("Nicht in den Kontakten.", "Not in the contacts."));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    save = ui.button(tr!("Speichern", "Save")).clicked();
                    dismiss = ui.button(tr!("Nein", "No")).clicked();
                });
            });
        if save {
            self.contact_form = Some(ContactForm::for_number(&number));
            self.page = Page::Contacts;
        }
        if save || dismiss {
            self.save_offer = None;
        }
    }

    /// Asks the server for the presence of these contacts (and no others).
    fn watch(&mut self, mut ids: Vec<String>) {
        ids.sort();
        ids.dedup();
        let mut current = self.watchlist.lock().unwrap();
        if *current != ids {
            *current = ids;
            if let Some(signal) = &self.watch_signal {
                let _ = signal.send(());
            }
        }
    }

    pub fn contacts_page(&mut self, ui: &mut egui::Ui) {
        if self.contact_form.is_some() {
            self.contact_form_page(ui);
            return;
        }
        ui.horizontal(|ui| {
            // As high as the three buttons beside it.
            let button = egui::vec2(36.0, 28.0);
            let width = ui.available_width() - 3.0 * (button.x + ui.spacing().item_spacing.x);
            let search = egui::TextEdit::singleline(&mut self.contact_search).hint_text(tr!("Name, Nummer, Abteilung ...", "Name, number, department ..."));
            ui.add(search.desired_width(width).min_size(egui::vec2(width, button.y)).align(egui::Align2::LEFT_CENTER));
            // The user's own contacts have no status.
            let company = self.contact_tab == ContactTab::Company;
            // A search goes through everybody, and the filter is back when it is over.
            let filterable = company && self.contact_search.trim().is_empty();
            let filter = ui
                .add_enabled(filterable, egui::Button::selectable(self.only_available && filterable, icon_text(ICON_FILTER_ALT).size(18.0)).frame_when_inactive(true).min_size(button))
                .on_hover_text(if self.only_available { tr!("Alle Kontakte anzeigen", "Show all contacts") } else { tr!("Nur verfügbare Kontakte anzeigen", "Show available contacts only") })
                .on_disabled_hover_text(if company { tr!("Die Suche zeigt alle Kontakte, auch nicht verfügbare", "The search shows all contacts, also those not available") } else { tr!("Nur für Kontakte der Firma", "For company contacts only") });
            if filter.clicked() {
                self.only_available = !self.only_available;
                self.available_scan = Default::default();
            }
            let refresh = ui.add_enabled(!self.directory_loading, egui::Button::new(icon_text(ICON_REFRESH).size(18.0)).min_size(button)).on_hover_text(tr!("Verzeichnis neu abgleichen", "Synchronise the directory again"));
            if refresh.clicked() {
                if let Some(tx) = &self.refresh_directory {
                    self.directory_loading = tx.try_send(()).is_ok();
                }
            }
            if ui.add(egui::Button::new(icon_text(ICON_ADD).size(18.0)).min_size(button)).on_hover_text(tr!("Hinzufügen", "Add")).clicked() {
                self.contact_form = Some(ContactForm::default());
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.contact_tab, ContactTab::Company, tr!("Firma", "Company"));
            ui.selectable_value(&mut self.contact_tab, ContactTab::Own, tr!("Eigene", "Own"));
            // The groups of the server divide the corporate directory only.
            if self.contact_tab == ContactTab::Company && !self.groups.is_empty() {
                ui.separator();
                if ui.add(egui::Button::selectable(self.contact_group.is_none(), tr!("Alle", "All"))).clicked() {
                    self.contact_group = None;
                }
                for (index, group) in self.groups.iter().enumerate() {
                    if ui.add(egui::Button::selectable(self.contact_group == Some(index), &group.name)).clicked() {
                        self.contact_group = Some(index);
                    }
                }
            }
        });
        ui.separator();

        let own = self.contact_tab == ContactTab::Own;
        let needle = self.contact_search.trim().to_lowercase();
        let list = if own { &self.own_contacts } else { &self.contacts };
        let members = self.contact_group.and_then(|i| self.groups.get(i)).map(|g| &g.members).filter(|_| !own);
        let mut matching: Vec<usize> = list
            .iter()
            .enumerate()
            .filter(|(_, c)| members.is_none_or(|m| m.contains(&c.id)) && contact_matches(c, &needle))
            .map(|(index, _)| index)
            .collect();
        // The phone book is not listed: only a search in all company contacts brings up its
        // entries, after those of the directory.
        // They have no status either, so the filter for it does not apply to a search.
        let only_available = self.only_available && !own && needle.is_empty();
        let searched = !own && members.is_none() && !needle.is_empty();
        let extra: Vec<usize> = self.phone_book.iter().enumerate().filter(|(_, c)| searched && contact_matches(c, &needle)).map(|(index, _)| index).collect();
        // Only the presence of the contacts at the top of the list is asked for, or that of
        // all of them to find those who are available.
        let mut progress = None;
        let wanted = if only_available {
            let available = |id: &str| self.contact_presence.get(&id.to_lowercase()).is_some_and(|p| p.indicator() == Indicator::Available);
            let now = ui.input(|i| i.time);
            let all = matching.iter().filter_map(|i| list[*i].presence_id.clone()).collect();
            let wanted = self.available_scan.watch(all, now, available).to_vec();
            if let Some(rest) = self.available_scan.remaining(now) {
                ui.ctx().request_repaint_after(Duration::from_secs_f64(rest.max(0.0)));
            }
            progress = self.available_scan.progress();
            matching.retain(|i| list[*i].presence_id.as_deref().is_some_and(available));
            Some(wanted)
        } else {
            // Others are watched now, so the filter has to start over afterwards.
            self.available_scan = Default::default();
            (!matching.is_empty()).then(|| matching.iter().take(PRESENCE_WATCHED).filter_map(|i| list[*i].presence_id.clone()).collect())
        };
        // With many contacts it takes a few rounds, see `available::Scan`.
        if let Some((checked, all)) = progress.filter(|(_, all)| *all > wsp::MAX_WATCHED) {
            ui.label(egui::RichText::new(trf!("Status wird abgefragt ... {checked} von {all}", "Asking for the status ... {checked} of {all}")).weak().small());
        }
        let nobody = list.is_empty();
        if let Some(wanted) = wanted {
            self.watch(wanted);
        }
        if matching.is_empty() && extra.is_empty() {
            ui.add_space(8.0);
            ui.label(match (nobody, own, self.directory_loading) {
                (true, true, _) => tr!("Noch keine eigenen Kontakte. Mit dem Plus oben legst du einen an.", "No contacts of your own yet. The plus above creates one."),
                (true, false, true) => tr!("Verzeichnis wird geladen ...", "Loading the directory ..."),
                (true, false, false) => tr!("Das Verzeichnis ist leer.", "The directory is empty."),
                (false, ..) if only_available && progress.is_some() => tr!("Status wird abgefragt ...", "Asking for the status ..."),
                (false, ..) if only_available => tr!("Keine verfügbaren Kontakte.", "Nobody is available."),
                (false, ..) => tr!("Keine Treffer.", "No matches."),
            });
            return;
        }
        let teams = self.teams_manages_status();
        let list = if own { &self.own_contacts } else { &self.contacts };
        let mut dial = None;
        let mut edit = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let found = matching.iter().map(|index| &list[*index]).chain(extra.iter().map(|index| &self.phone_book[*index]));
            for contact in found.take(CONTACTS_SHOWN) {
                let presence = contact.presence_id.as_ref().and_then(|id| self.contact_presence.get(&id.to_lowercase()));
                ui.horizontal(|ui| {
                    let name = if self.last_name_first { contact.name_last_first() } else { contact.name() };
                    // Only for rows in sight, so that not the pictures of everybody are loaded.
                    let row = egui::Rect::from_min_size(ui.cursor().min, egui::Vec2::splat(30.0));
                    let photo = if ui.is_rect_visible(row) { self.pictures.of(contact) } else { None };
                    let avatar = avatar_widget(ui, 30.0, photo.as_ref(), &initials(&contact.name()), presence.map(|p| Mark::of(p.indicator())), self.status_signs);
                    if contact.id.starts_with(carddav::ID_PREFIX) {
                        external_badge(ui, avatar.rect);
                        avatar.on_hover_text(tr!("Aus einem externen Adressbuch", "From an external address book"));
                    }
                    ui.vertical(|ui| {
                        // The call button comes after the texts.
                        let width = ui.available_width() - 48.0;
                        ui.label(theme::bold(if name.is_empty() { tr!("(ohne Namen)", "(no name)") } else { &name }));
                        let details: Vec<&str> = [contact.department.as_str(), contact.company.as_str()].into_iter().filter(|d| !d.is_empty()).collect();
                        let status = presence.map(|p| p.status_name.as_str()).filter(|s| !s.is_empty()).map(|s| if teams { micollab::teams_status_name(s) } else { s });
                        let line = details.into_iter().chain(status).collect::<Vec<_>>().join(" · ");
                        if !line.is_empty() {
                            ui.label(egui::RichText::new(line).color(ui.visuals().text_color()).small());
                        }
                        if let Some(text) = presence.and_then(|p| p.message.as_deref()).filter(|text| !text.is_empty()) {
                            message::of_contact(ui, text, width);
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // One call button; a click opens the choice of the contact's numbers.
                        let button = ui
                            .add_enabled(!contact.phones.is_empty(), egui::Button::new(icon_text(ICON_CALL).size(18.0)))
                            .on_hover_text(tr!("Anrufen", "Call"))
                            .on_disabled_hover_text(tr!("Keine Nummer hinterlegt", "No number stored"));
                        let mut menu = egui::Popup::menu(&button);
                        if self.demo_number_menu && contact.phones.len() > 1 {
                            menu = menu.open(true);
                        }
                        menu.show(|ui| {
                            ui.set_min_width(190.0);
                            for phone in &contact.phones {
                                // Number on the left, its kind (Work, Mobile, ...) on the right.
                                if ui.add(egui::Button::new(&phone.number).shortcut_text(phone_label(&phone.label))).clicked() {
                                    dial = Some(phone.number.clone());
                                    ui.close();
                                }
                            }
                        });
                        if own && ui.button(icon_text(ICON_EDIT).size(18.0)).on_hover_text(tr!("Bearbeiten", "Edit")).clicked() {
                            edit = Some(ContactForm::edit(contact));
                        }
                    });
                });
                ui.separator();
            }
            if matching.len() + extra.len() > CONTACTS_SHOWN {
                ui.label(egui::RichText::new(trf!("{} weitere Kontakte – Suche verfeinern.", "{} more contacts – refine the search.", matching.len() + extra.len() - CONTACTS_SHOWN)).weak());
            }
        });
        if edit.is_some() {
            self.contact_form = edit;
        }
        if let Some(number) = dial {
            self.dial = number;
            self.page = Page::Phone;
            self.place_call();
        }
    }

    /// The form for one of the user's own contacts, shown in place of the list.
    fn contact_form_page(&mut self, ui: &mut egui::Ui) {
        let Some(form) = &mut self.contact_form else { return };
        let (mut save, mut cancel, mut delete) = (false, false, false);
        ui.heading(if form.id.is_empty() { tr!("Neuer Kontakt", "New contact") } else { tr!("Kontakt bearbeiten", "Edit contact") });
        ui.add_space(8.0);
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let complete = form.complete();
            let [work, mobile, home] = &mut form.numbers;
            let fields = [
                (tr!("Vorname", "First name"), &mut form.first_name),
                (tr!("Nachname", "Last name"), &mut form.last_name),
                (tr!("Firma", "Company"), &mut form.company),
                (tr!("Abteilung", "Department"), &mut form.department),
                (tr!("E-Mail", "Email"), &mut form.email),
                (tr!("Telefon geschäftlich", "Business phone"), work),
                (tr!("Telefon mobil", "Mobile phone"), mobile),
                (tr!("Telefon privat", "Home phone"), home),
            ];
            egui::Grid::new("contact_form").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                for (label, value) in fields {
                    ui.label(label);
                    ui.add(egui::TextEdit::singleline(value).desired_width(240.0));
                    ui.end_row();
                }
            });
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                save = ui.add_enabled(complete, egui::Button::new(tr!("Speichern", "Save"))).on_disabled_hover_text(tr!("Vor- oder Nachname fehlt", "First or last name is missing")).clicked();
                cancel = ui.button(tr!("Abbrechen", "Cancel")).clicked();
                if !form.id.is_empty() {
                    ui.add_space(16.0);
                    // Deleting takes a second click on the same button.
                    if ui.button(if form.confirm_delete { tr!("Wirklich löschen?", "Really delete?") } else { tr!("Löschen", "Delete") }).clicked() {
                        delete = form.confirm_delete;
                        form.confirm_delete = true;
                    }
                }
            });
        });
        if save {
            self.save_contact_form();
        } else if delete {
            self.delete_contact_form();
        } else if cancel {
            self.contact_form = None;
        }
    }
}

/// Up to two initials of a name: first and last word, e.g. "Erika von Muster" -> "EM".
/// A login name like "e.muster@example.org" gives "EM" as well.
pub fn initials(name: &str) -> String {
    let name = name.split('@').next().unwrap_or(name);
    let words: Vec<&str> = name.split(|c: char| c.is_whitespace() || c == '.' || c == ',' || c == '_' || c == '-').filter(|w| !w.is_empty()).collect();
    let first = words.first().and_then(|w| w.chars().next());
    let last = if words.len() > 1 { words.last().and_then(|w| w.chars().next()) } else { None };
    let text: String = first.into_iter().chain(last).flat_map(char::to_uppercase).collect();
    if text.is_empty() {
        "?".to_string()
    } else {
        text
    }
}
