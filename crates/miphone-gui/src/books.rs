//! The external address books: the window in which they are managed, and their download.

use eframe::egui;
use egui_material_icons::icons::{ICON_DELETE, ICON_EDIT, ICON_REFRESH};
use egui_material_icons::icon_text;
use miphone::micollab::Contact;
use miphone::store::{AddressBook, DirectoryCache, Store};
use miphone::{carddav, tr, trf};

use crate::window::{is_drawn, title_bar, window_edges, window_icon, TITLE_BAR_HEIGHT};
use crate::{theme, App};

/// The form for an external address book, in the window of the address books.
#[derive(Default)]
pub struct BookForm {
    /// Id of the book that is changed; empty for a new one.
    pub id: String,
    pub name: String,
    pub url: String,
    pub user: String,
    pub password: String,
}

impl BookForm {
    pub fn edit(book: &AddressBook) -> BookForm {
        BookForm { id: book.id.clone(), name: book.name.clone(), url: book.url.clone(), user: book.user.clone(), password: book.password.clone() }
    }

    /// The address in full, or nothing if it cannot be one of a CardDAV server. A domain on
    /// its own becomes the place where its server tells where the address books are; if
    /// there is a path, only the `https://` is added.
    pub fn address(&self) -> Option<String> {
        let typed = self.url.trim();
        if let Some(rest) = typed.strip_prefix("https://") {
            return (!rest.is_empty()).then(|| typed.to_string());
        }
        let (host, path) = typed.split_once('/').unwrap_or((typed, ""));
        // Not another protocol, nor something that is no server, such as an e-mail address.
        if host.is_empty() || host.starts_with(':') || typed.contains("://") || host.contains(|c: char| c.is_whitespace() || c == '@') {
            return None;
        }
        Some(format!("https://{host}/{}", if path.is_empty() { ".well-known/carddav" } else { path }))
    }

    /// Whether the address can be one of a CardDAV server.
    pub fn complete(&self) -> bool {
        self.address().is_some()
    }

    /// The book as it is saved. It gets a new id, so that nothing loaded for the address
    /// or login it had before is taken for its contents.
    pub fn book(&self) -> AddressBook {
        let url = self.address().unwrap_or_else(|| self.url.trim().to_string());
        let host = url.trim_start_matches("https://").split(['/', ':']).next().unwrap_or_default().to_string();
        let name = Some(self.name.trim()).filter(|name| !name.is_empty()).map_or(host, str::to_string);
        // Without a user name there is no login, whatever is left in the password field.
        let user = self.user.trim().to_string();
        let password = if user.is_empty() { String::new() } else { self.password.clone() };
        AddressBook { id: AddressBook::new_id(), kind: AddressBook::CARDDAV.into(), name, url, user, password }
    }
}

/// An external address book as downloaded, by its id, or why that failed.
pub type BookResult = (String, Result<Vec<Contact>, String>);

/// How the download of an external address book went.
pub enum BookState {
    Loading,
    Loaded,
    Failed(String),
}

impl App {
    /// Starts with the external address books as last downloaded and downloads them anew in
    /// the background.
    pub fn load_address_books(&mut self, ctx: &egui::Context) {
        let caches = self.store.as_ref().map(Store::load_address_books).unwrap_or_default();
        self.book_contacts = caches.into_iter().filter(|cache| self.address_books.iter().any(|book| book.id == cache.owner)).map(|cache| (cache.owner, cache.contacts)).collect();
        self.merge_address_books();
        for book in self.address_books.clone() {
            self.download_address_book(ctx, &book);
        }
    }

    /// Downloads one external address book in the background.
    fn download_address_book(&mut self, ctx: &egui::Context, book: &AddressBook) {
        if self.demo {
            return;
        }
        self.book_states.insert(book.id.clone(), BookState::Loading);
        let (tx, ctx, book) = (self.phone_book_results.0.clone(), ctx.clone(), book.clone());
        self.runtime.spawn(async move {
            let _ = tx.send((book.id.clone(), carddav::fetch(&book.url, book.login()).await.map_err(|e| format!("{e:#}"))));
            ctx.request_repaint();
        });
    }

    /// Takes in the address books whose download is through and stores them encrypted.
    pub fn update_address_books(&mut self) {
        while let Ok((id, result)) = self.phone_book_results.1.try_recv() {
            // A book that was removed or changed in the meantime is of no use any more.
            let Some(name) = self.address_books.iter().find(|book| book.id == id).map(|book| book.name.clone()) else { continue };
            match result {
                Ok(contacts) => {
                    self.status_line = trf!("Adressbuch „{name}“ geladen: {} Kontakte.", "Address book \"{name}\" loaded: {} contacts.", contacts.len());
                    self.book_contacts.insert(id.clone(), contacts);
                    self.book_states.insert(id, BookState::Loaded);
                    self.merge_address_books();
                    self.save_address_books();
                }
                // What was loaded the last time stays in use.
                Err(error) => {
                    self.status_line = trf!("Adressbuch „{name}“: {error}", "Address book \"{name}\": {error}");
                    self.book_states.insert(id, BookState::Failed(error));
                }
            }
        }
    }

    /// Puts the contacts of all external address books together. One that is in several of
    /// them is taken from the first.
    pub fn merge_address_books(&mut self) {
        let mut seen = std::collections::HashSet::new();
        let books = self.address_books.iter().filter_map(|book| self.book_contacts.get(&book.id));
        let contacts = books.flatten().filter(|contact| seen.insert(contact.id.as_str())).cloned().collect();
        self.set_phone_book(contacts);
    }

    /// Stores what the external address books hold, for the next start.
    fn save_address_books(&mut self) {
        self.ensure_store();
        let cache = |book: &AddressBook| self.book_contacts.get(&book.id).map(|contacts| DirectoryCache { owner: book.id.clone(), timestamp: serde_json::Value::Null, contacts: contacts.clone(), with_pictures: false });
        let caches: Vec<DirectoryCache> = self.address_books.iter().filter_map(cache).collect();
        if let Some(Err(e)) = self.store.as_ref().map(|s| s.save_address_books(&caches)) {
            self.status_line = trf!("Adressbücher konnten nicht gespeichert werden: {e:#}", "The address books could not be saved: {e:#}");
        }
    }

    /// Adds the address book of the form, or puts it in the place of the one it changes.
    fn save_book_form(&mut self, ctx: &egui::Context) {
        let Some(form) = self.book_form.take() else { return };
        let book = form.book();
        match self.address_books.iter_mut().find(|known| known.id == form.id) {
            Some(known) => {
                // Only another name leaves what was loaded as it is.
                if (&known.url, &known.user, &known.password) == (&book.url, &book.user, &book.password) {
                    known.name = book.name;
                    self.persist();
                    return;
                }
                self.book_contacts.remove(&known.id);
                self.book_states.remove(&known.id);
                *known = book.clone();
            }
            None => self.address_books.push(book.clone()),
        }
        self.persist();
        self.merge_address_books();
        self.save_address_books();
        self.download_address_book(ctx, &book);
    }

    fn delete_address_book(&mut self, id: &str) {
        self.address_books.retain(|book| book.id != id);
        self.book_contacts.remove(id);
        self.book_states.remove(id);
        self.persist();
        self.merge_address_books();
        self.save_address_books();
    }

    /// The window of the external address books: a native window of its own beside the
    /// main one.
    pub fn books_window(&mut self, ctx: &egui::Context) {
        if !self.books_window {
            return;
        }
        let title = tr!("Externe Adressbücher – miphone", "External address books – miphone");
        let window = egui::ViewportId::from_hash_of("address_books");
        let builder = egui::ViewportBuilder::default()
            .with_title(title)
            .with_decorations(false)
            .with_visible(is_drawn(ctx, window))
            .with_inner_size([760.0, 400.0 + TITLE_BAR_HEIGHT])
            .with_min_inner_size([520.0, 260.0 + TITLE_BAR_HEIGHT])
            .with_icon(window_icon());
        ctx.show_viewport_immediate(window, builder, |ui, _class| {
            title_bar(ui, title);
            window_edges(ui.ctx());
            egui::CentralPanel::default().show(ui, |ui| {
                if self.book_form.is_some() {
                    self.book_form_page(ui);
                } else {
                    self.books_table(ui);
                }
            });
            if ui.ctx().input(|input| input.viewport().close_requested()) {
                (self.books_window, self.book_form, self.book_delete) = (false, None, None);
            }
        });
    }

    /// The external address books as a table, with what can be done with each.
    fn books_table(&mut self, ui: &mut egui::Ui) {
        let (mut reload, mut edit, mut delete) = (None, None, None);
        ui.horizontal(|ui| {
            ui.heading(tr!("Externe Adressbücher", "External address books"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // The kinds of address book there are; so far one.
                ui.menu_button(tr!("Hinzufügen", "Add"), |ui| {
                    if ui.button("CardDAV").clicked() {
                        self.book_form = Some(BookForm::default());
                        self.book_delete = None;
                    }
                });
            });
        });
        ui.label(egui::RichText::new(tr!("Ihre Kontakte stehen nicht in der Kontaktliste. Die Suche in den Firmenkontakten findet sie, und Anrufer bekommen ihre Namen.", "Their contacts are not in the contact list. The search in the company contacts finds them, and callers get their names.")).weak().small());
        ui.add_space(10.0);
        if self.address_books.is_empty() {
            ui.label(tr!("Noch kein Adressbuch eingerichtet.", "No address book set up yet."));
            return;
        }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            // The columns share the width of the window: the name and above all the address
            // take what the others leave.
            let gap = 12.0;
            let (kind, state, actions) = (62.0, 104.0, 108.0);
            let rest = (ui.available_width() - kind - state - actions - 4.0 * gap - 12.0).max(160.0);
            let name = (rest * 0.3).clamp(60.0, 220.0);
            let widths = [name, kind, rest - name, state, actions];
            let row = |ui: &mut egui::Ui, striped: bool, cells: &mut dyn FnMut(usize, &mut egui::Ui)| {
                let background = ui.painter().add(egui::Shape::Noop);
                let line = ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (column, width) in widths.into_iter().enumerate() {
                        ui.add_space(if column == 0 { 6.0 } else { gap });
                        let layout = if column == 4 { egui::Layout::right_to_left(egui::Align::Center) } else { egui::Layout::left_to_right(egui::Align::Center) };
                        ui.allocate_ui_with_layout(egui::vec2(width, 28.0), layout, |ui| {
                            ui.set_min_size(egui::vec2(width, 28.0));
                            ui.set_max_width(width);
                            ui.spacing_mut().item_spacing.x = 6.0;
                            cells(column, ui);
                        });
                    }
                });
                if striped {
                    let rect = line.response.rect.with_max_x(line.response.rect.left() + widths.iter().sum::<f32>() + 4.0 * gap + 12.0);
                    ui.painter().set(background, egui::Shape::rect_filled(rect, 4.0, ui.visuals().faint_bg_color));
                }
            };
            let titles = [tr!("Name", "Name"), tr!("Typ", "Type"), tr!("Adresse", "Address"), tr!("Stand", "State"), ""];
            row(ui, false, &mut |column, ui| {
                ui.label(theme::bold(titles[column]));
            });
            for (index, book) in self.address_books.iter().enumerate() {
                let count = self.book_contacts.get(&book.id).map(Vec::len);
                let contacts = |n: usize| if n == 1 { tr!("1 Kontakt", "1 contact").to_string() } else { trf!("{n} Kontakte", "{n} contacts") };
                let loading = matches!(self.book_states.get(&book.id), Some(BookState::Loading));
                row(ui, index % 2 == 0, &mut |column, ui| match column {
                    0 => {
                        ui.add(egui::Label::new(&book.name).truncate());
                    }
                    1 => {
                        ui.label(if book.kind == AddressBook::CARDDAV { "CardDAV" } else { book.kind.as_str() });
                    }
                    2 => {
                        let address = if book.user.is_empty() { book.url.clone() } else { trf!("{}\nAnmeldung als {}", "{}\nSigns in as {}", book.url, book.user) };
                        ui.add(egui::Label::new(&book.url).truncate()).on_hover_text(address);
                    }
                    3 => match self.book_states.get(&book.id) {
                        Some(BookState::Loading) => {
                            ui.add(egui::Spinner::new().size(14.0));
                            ui.label(tr!("Lädt ...", "Loading ..."));
                        }
                        Some(BookState::Failed(error)) => {
                            ui.colored_label(ui.visuals().error_fg_color, tr!("Fehler", "Error")).on_hover_text(error);
                        }
                        Some(BookState::Loaded) | None => {
                            ui.label(count.map_or_else(|| tr!("Noch nicht geladen", "Not loaded yet").to_string(), contacts));
                        }
                    },
                    // From the right edge inwards.
                    _ => {
                        // Deleting takes a second click on the same button.
                        if self.book_delete.as_deref() == Some(book.id.as_str()) {
                            if ui.button(tr!("Wirklich löschen?", "Really delete?")).clicked() {
                                delete = Some(book.id.clone());
                            }
                            return;
                        }
                        if ui.button(icon_text(ICON_DELETE)).on_hover_text(tr!("Löschen", "Delete")).clicked() {
                            self.book_delete = Some(book.id.clone());
                        }
                        if ui.button(icon_text(ICON_EDIT)).on_hover_text(tr!("Bearbeiten", "Edit")).clicked() {
                            edit = Some(BookForm::edit(book));
                        }
                        if ui.add_enabled(!loading, egui::Button::new(icon_text(ICON_REFRESH))).on_hover_text(tr!("Neu laden", "Load again")).clicked() {
                            reload = Some(book.clone());
                        }
                    }
                });
            }
            // Why a download failed, readable without pointing at it.
            for book in &self.address_books {
                if let Some(BookState::Failed(error)) = self.book_states.get(&book.id) {
                    ui.add_space(6.0);
                    // What was loaded the last time stays in use.
                    let kept = match self.book_contacts.get(&book.id).map(Vec::len) {
                        Some(n) => trf!(" Es gilt der Stand vom letzten Mal ({n} Kontakte).", " What was loaded the last time stays in use ({n} contacts)."),
                        None => String::new(),
                    };
                    ui.label(egui::RichText::new(format!("{}: {error}.{kept}", book.name)).color(ui.visuals().error_fg_color).small());
                }
            }
        });
        if let Some(book) = reload {
            let ctx = ui.ctx().clone();
            self.download_address_book(&ctx, &book);
        }
        if let Some(form) = edit {
            self.book_form = Some(form);
            self.book_delete = None;
        }
        if let Some(id) = delete {
            self.book_delete = None;
            self.delete_address_book(&id);
        }
    }

    /// The form for an external address book, shown in place of the table.
    fn book_form_page(&mut self, ui: &mut egui::Ui) {
        let Some(form) = &mut self.book_form else { return };
        let (mut save, mut cancel) = (false, false);
        ui.heading(if form.id.is_empty() { tr!("Adressbuch hinzufügen", "Add an address book") } else { tr!("Adressbuch bearbeiten", "Edit the address book") });
        ui.add_space(8.0);
        egui::Grid::new("book_form").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label(tr!("Typ", "Type"));
            ui.label("CardDAV");
            ui.end_row();
            ui.label(tr!("Name", "Name"));
            ui.add(egui::TextEdit::singleline(&mut form.name).hint_text(tr!("z. B. Kunden", "e.g. Customers")).desired_width(380.0));
            ui.end_row();
            ui.label(tr!("Adresse", "Address"));
            ui.add(egui::TextEdit::singleline(&mut form.url).hint_text("https://server/.well-known/carddav").desired_width(380.0));
            ui.end_row();
            ui.label(tr!("Benutzername", "User name"));
            ui.add(egui::TextEdit::singleline(&mut form.user).desired_width(380.0));
            ui.end_row();
            ui.label(tr!("Kennwort", "Password"));
            ui.add(egui::TextEdit::singleline(&mut form.password).password(true).desired_width(380.0));
            ui.end_row();
        });
        ui.add_space(4.0);
        ui.label(egui::RichText::new(tr!("Benutzername und Kennwort nur ausfüllen, wenn der Server eine Anmeldung verlangt. Sie werden verschlüsselt auf diesem Computer gespeichert.", "Fill in user name and password only if the server asks for a login. They are stored encrypted on this computer.")).weak().small());
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            save = ui.add_enabled(form.complete(), egui::Button::new(tr!("Speichern", "Save"))).on_disabled_hover_text(tr!("Die Domäne des Servers oder eine Adresse mit https:// eingeben", "Enter the domain of the server or an address with https://")).clicked();
            cancel = ui.button(tr!("Abbrechen", "Cancel")).clicked();
        });
        if save {
            let ctx = ui.ctx().clone();
            self.save_book_form(&ctx);
        } else if cancel {
            self.book_form = None;
        }
    }
}
