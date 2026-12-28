//! The user's own status, message and numbers.

use eframe::egui;
use egui_material_icons::icons::ICON_KEYBOARD_ARROW_DOWN;
use miphone::ua::{CallPhase, Command};
use miphone::wsp::Presence;
use miphone::{micollab, tr};

use crate::backend::{offline_text, OwnChange};
use crate::mark::Mark;
use crate::theme::{self, Palette};
use crate::window::{is_drawn, title_bar, window_edges, window_icon, TITLE_BAR_HEIGHT};
use crate::{numbers, statuses, App};

impl App {
    /// The window in which the user sets where calls go in each status.
    pub fn statuses_window(&mut self, ctx: &egui::Context) {
        if !self.status_window {
            return;
        }
        let title = tr!("Status verwalten – miphone", "Manage status – miphone");
        let window = egui::ViewportId::from_hash_of("statuses");
        let builder = egui::ViewportBuilder::default()
            .with_title(title)
            .with_decorations(false)
            .with_visible(is_drawn(ctx, window))
            .with_inner_size([440.0, 520.0 + TITLE_BAR_HEIGHT])
            .with_min_inner_size([340.0, 320.0 + TITLE_BAR_HEIGHT])
            .with_icon(window_icon());
        ctx.show_viewport_immediate(window, builder, |ui, _class| {
            title_bar(ui, title);
            window_edges(ui.ctx());
            let teams = self.teams_manages_status();
            let request = egui::CentralPanel::default().show(ui, |ui| self.status_page.show(ui, teams)).inner;
            if let Some(request) = request {
                self.request_statuses(request);
            }
            if ui.ctx().input(|input| input.viewport().close_requested()) {
                self.status_window = false;
            }
        });
    }

    pub fn request_statuses(&mut self, request: statuses::Request) {
        if !self.status_requests.as_ref().is_some_and(|tx| tx.try_send(request).is_ok()) {
            self.status_page.not_connected();
        }
    }

    /// The window with the user's numbers.
    pub fn own_numbers_window(&mut self, ctx: &egui::Context) {
        if !self.numbers_window {
            return;
        }
        let title = tr!("Meine Nummern – miphone", "My numbers – miphone");
        let window = egui::ViewportId::from_hash_of("own_numbers");
        let builder = egui::ViewportBuilder::default()
            .with_title(title)
            .with_decorations(false)
            .with_visible(is_drawn(ctx, window))
            .with_inner_size([440.0, 520.0 + TITLE_BAR_HEIGHT])
            .with_min_inner_size([340.0, 360.0 + TITLE_BAR_HEIGHT])
            .with_icon(window_icon());
        ctx.show_viewport_immediate(window, builder, |ui, _class| {
            title_bar(ui, title);
            window_edges(ui.ctx());
            let request = egui::CentralPanel::default().show(ui, |ui| self.numbers_page.show(ui)).inner;
            if let Some(request) = request {
                self.request_numbers(request);
            }
            if ui.ctx().input(|input| input.viewport().close_requested()) {
                self.numbers_window = false;
            }
        });
    }

    pub fn request_numbers(&mut self, request: numbers::Request) {
        if !self.number_requests.as_ref().is_some_and(|tx| tx.try_send(request).is_ok()) {
            self.numbers_page.not_connected();
        }
    }

    /// The mark for the status and a note about the phone state. Like in the MiCollab client
    /// the phone state wins over the chosen status: busy while in a call, blinking while it
    /// rings.
    fn status(&self) -> (Mark, &'static str) {
        match (&self.state.call, self.state.registered) {
            (Some(call), _) => match call.phase {
                CallPhase::Incoming => (Mark::Ringing, tr!("Eingehender Anruf", "Incoming call")),
                CallPhase::Dialing => (Mark::Ringing, tr!("Ruft an", "Calling")),
                CallPhase::Active => (Mark::Busy, tr!("Im Gespräch", "In a call")),
                CallPhase::Held => (Mark::Busy, tr!("Gehalten", "On hold")),
            },
            (None, false) => (Mark::Offline, tr!("Telefon nicht verbunden", "Phone not connected")),
            // The server's view of our presence decides, as in the MiCollab client.
            (None, true) => match (self.presence.as_ref().map(Presence::indicator), &self.current_status) {
                (Some(indicator), _) => {
                    let mark = Mark::of(indicator);
                    (mark, if matches!(mark, Mark::DoNotDisturb | Mark::Offline) { mark.label() } else { "" })
                }
                // No presence from the server yet: estimate from the chosen status.
                (None, Some(s)) if !s.available_for_calls => (Mark::Busy, ""),
                (None, Some(s)) if s.im_status.eq_ignore_ascii_case("away") => (Mark::Away, ""),
                (None, _) => (Mark::Available, ""),
            },
        }
    }

    /// Signs the phone off at the telephone system, or in again. The connection to MiCollab
    /// stays, with contacts and statuses.
    fn toggle_connection(&mut self) {
        if self.offline.take().is_some() {
            self.send(Command::Connect);
            self.status_line = Self::connecting_text(self.teleworker).into();
        } else {
            self.send(Command::Disconnect);
            self.status_line = tr!("Trenne das Telefon ...", "Disconnecting the phone ...").into();
        }
    }

    /// Whether the status is managed in Microsoft Teams and cannot be chosen here.
    pub fn teams_manages_status(&self) -> bool {
        self.status_from_teams.unwrap_or_else(|| self.current_status.as_ref().is_some_and(|s| s.from_teams))
    }

    /// The user's name with the status dot before it. A click opens the list of statuses, or
    /// a note if they are managed in Teams.
    pub fn own_status(&mut self, ui: &mut egui::Ui, width: f32) {
        let palette = Palette::of(ui);
        let (mark, note) = self.status();
        let name = if self.user_name.is_empty() { self.login.user.clone() } else { self.user_name.clone() };
        let (dot, arrow) = (18.0, 20.0);
        let text = egui::WidgetText::from(theme::bold(&name).size(13.0)).into_galley(ui, Some(egui::TextWrapMode::Truncate), width - dot - arrow, egui::TextStyle::Body);
        let (rect, response) = ui.allocate_exact_size(egui::vec2(dot + text.size().x + arrow, 28.0), egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(rect.expand2(egui::vec2(6.0, 0.0)), theme::RADIUS, palette.surface_hovered);
        }
        if self.status_signs {
            // A little further left than the dot, so that the name stays above the message.
            mark.draw_sign(ui, egui::pos2(rect.left() + 6.0, rect.center().y));
        } else {
            mark.dot(ui, egui::pos2(rect.left() + 4.0, rect.center().y), 4.0);
        }
        let place = egui::pos2(rect.left() + dot, rect.center().y - text.size().y / 2.0);
        ui.painter().galley(place, text, palette.strong);
        theme::icon_at(ui, egui::pos2(rect.right() - 8.0, rect.center().y), ICON_KEYBOARD_ARROW_DOWN, 14.0, palette.muted);

        let teams = self.teams_manages_status();
        let status = match &self.current_status {
            Some(s) if teams => micollab::teams_status_name(&s.name),
            Some(s) => &s.name,
            None => tr!("Status unbekannt", "Status unknown"),
        };
        let mut hover = format!("{name}\n{status}");
        if !note.is_empty() {
            hover.push_str(&format!(" · {note}"));
        }
        let response = response.on_hover_text(hover).on_hover_cursor(egui::CursorIcon::PointingHand);

        let mut chosen = None;
        let mut toggle = false;
        let mut menu = egui::Popup::menu(&response);
        if self.demo_status_menu {
            menu = menu.open(true);
        }
        menu.show(|ui| {
            ui.set_width(240.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (label, hint) = match self.offline {
                        Some(_) => (tr!("Verbinden", "Connect"), tr!("Das Telefon hier wieder anmelden. Ein anderer Client wird dabei möglicherweise getrennt.", "Sign the phone in here again. Another client may be disconnected by this.")),
                        None => (tr!("Trennen", "Disconnect"), tr!("Das Telefon hier abmelden, z. B. um einen anderen Client zu verwenden. miphone bleibt geöffnet.", "Sign the phone off here, e.g. to use another client. miphone stays open.")),
                    };
                    // A menu draws its buttons without a frame; this one is no entry of the menu.
                    let button = match self.offline {
                        Some(_) => egui::Button::new(egui::RichText::new(label).color(egui::Color32::WHITE)).fill(theme::CONFIRM),
                        None => egui::Button::new(label).fill(palette.surface).stroke(egui::Stroke::new(1.0, palette.control)),
                    };
                    let button = ui.add_enabled(self.state.call.is_none(), button);
                    toggle = button.on_hover_text(hint).on_disabled_hover_text(tr!("Während eines Anrufs nicht möglich", "Not possible during a call")).clicked();
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| ui.add(egui::Label::new(theme::bold(&name)).truncate()));
                });
            });
            ui.separator();
            if let Some(end) = self.offline {
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| ui.label(offline_text(end)));
                ui.separator();
            }
            if teams {
                // A menu would stretch the lines to its full width.
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.label(tr!(
                        "Der Status wird von Microsoft Teams verwaltet und kann nur dort geändert werden.",
                        "The status is managed by Microsoft Teams and can only be changed there."
                    ));
                });
                return;
            }
            if self.statuses.is_empty() {
                ui.label(egui::RichText::new(tr!("Statusliste nicht verfügbar", "The list of statuses is not available")).weak());
            }
            for status in &self.statuses {
                let selected = self.current_status.as_ref().is_some_and(|c| c.id == status.id);
                if ui.add(egui::Button::selectable(selected, &status.name)).clicked() {
                    if !selected {
                        chosen = Some(status.clone());
                    }
                    ui.close();
                }
            }
        });
        if toggle {
            self.toggle_connection();
        }
        if let Some(status) = chosen {
            if let Some(tx) = &self.status_choice {
                let _ = tx.try_send(OwnChange::Status(status.id.clone()));
            }
            // Shown at once; the next message from the server confirms or corrects it.
            self.current_status = Some(status);
        }
    }

    /// The user's name and, below it, their personal message once the server has told it.
    pub fn own_lines(&mut self, ui: &mut egui::Ui) {
        let area = ui.available_rect_before_wrap();
        let (name, message) = (28.0, 20.0);
        let height = if self.own_message.known() { name + message } else { name };
        let top = egui::Rect::from_min_size(egui::pos2(area.left(), area.center().y - height / 2.0), egui::vec2(area.width(), name));
        ui.scope_builder(egui::UiBuilder::new().max_rect(top), |ui| self.own_status(ui, top.width()));
        let below = egui::Rect::from_min_size(top.left_bottom(), egui::vec2(area.width(), message));
        if let Some(text) = self.own_message.show(ui, below) {
            let sent = self.status_choice.as_ref().is_some_and(|tx| tx.try_send(OwnChange::Message(text)).is_ok());
            if !sent {
                self.own_message.on_refused();
            }
        }
    }
}
