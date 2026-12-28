//! Calls: what the telephone system reports, what the user does with a call, and how it is
//! shown, on the phone page and in the popup.

use std::time::{Duration, Instant};

use eframe::egui;
use egui_material_icons::icons::{ICON_CALL, ICON_CALL_END, ICON_MIC, ICON_MIC_OFF, ICON_PAUSE, ICON_PLAY_ARROW, ICON_SWAP_CALLS};
use miphone::ua::{self, CallId, CallPhase, CallSnapshot, Command, Snapshot};
use miphone::{cti, tr, trf};

use crate::contacts::number_key;
use crate::dial::{KEY_GAP, PAD_WIDTH};
use crate::history::{format_duration, number_of};
use crate::settings::Section;
use crate::theme::{self, Palette, Sign, Tile};
use crate::{popup, App, Page};

/// How long the server may take to answer before something else can be asked for.
const CALL_ANSWER: Duration = Duration::from_secs(4);

/// A call that is there now, with what the history needs to know about it later.
pub struct Tracked {
    pub id: CallId,
    pub peer: String,
    pub incoming: bool,
    pub started: chrono::DateTime<chrono::Local>,
    pub connected: Option<Instant>,
    /// Somebody else was connected with this one while it still rang there.
    pub forwarded: bool,
}

/// The popup does not mute this soon after the call was answered.
const MUTE_GRACE: Duration = Duration::from_millis(600);

/// The popup of a call in progress waits this long after the user left the windows of the
/// program: on the way from one of them to another none has the focus for a moment.
pub const LEAVE_GRACE: Duration = Duration::from_millis(300);

impl App {
    /// What the popup shows: a call that rings here, one in progress, or a made-up one for the
    /// settings. A call in progress, whoever made it, is watched in the main window, so the
    /// popup shows it only while the user works with another program.
    pub fn popup_call(&self) -> Option<popup::Content> {
        self.popup_corner?;
        let Some(call) = &self.state.call else {
            return self.popup_preview.map(|_| popup::Content { peer: "Erika Muster (1001)".into(), queue: None, photo: None, talk: None });
        };
        if !(call.phase == CallPhase::Incoming || self.elsewhere) || self.popup_closed || self.closing.is_some() {
            return None;
        }
        let talk = match call.phase {
            CallPhase::Incoming => None,
            _ if let Some(line) = self.line_in_use() => Some(popup::Talk { since: line.connected, held: line.held, muted: call.muted }),
            CallPhase::Dialing => Some(popup::Talk { since: None, held: false, muted: call.muted }),
            CallPhase::Active | CallPhase::Held => Some(popup::Talk { since: Some(self.shown()?.connected?), held: call.phase == CallPhase::Held, muted: call.muted }),
        };
        Some(popup::Content { peer: self.named(&self.partner()?), queue: call.queue.clone(), photo: self.caller_photo.clone(), talk })
    }

    /// Finds out whether the user works with another program. A click on the popup changes
    /// nothing about that: it stays for those who are elsewhere, and who answers there with
    /// the main window in use goes on in that.
    fn update_elsewhere(&mut self, ctx: &egui::Context) {
        let (popups, windows): (Vec<_>, Vec<_>) = ctx.input(|i| i.raw.viewports.iter().map(|(id, window)| (*id, window.focused)).partition(|(id, _)| *id == popup::viewport()));
        let popup = popups.iter().any(|(_, focused)| *focused == Some(true));
        let main = windows.iter().any(|(id, focused)| *id == egui::ViewportId::ROOT && *focused != Some(false));
        let other = windows.iter().any(|(id, focused)| *id != egui::ViewportId::ROOT && *focused == Some(true));
        if main || other {
            (self.elsewhere_since, self.elsewhere) = (None, false);
        } else if !popup {
            let since = self.elsewhere_since.get_or_insert_with(Instant::now).elapsed();
            self.elsewhere = since >= LEAVE_GRACE;
        }
        // What is known of the windows beside the main one is as old as the last picture.
        if self.state.call.is_some() && !main && !self.elsewhere {
            ctx.request_repaint_after(LEAVE_GRACE);
        }
    }

    /// Acts on what was clicked in the popup and ends the sample of it after a while.
    pub fn update_popup(&mut self, ctx: &egui::Context) {
        use popup::Choice;
        self.update_elsewhere(ctx);
        let clicked = self.popup_clicked.lock().unwrap().take();
        if let Some(choice) = clicked {
            // The call may have changed just before the click, so the click has to fit it.
            match (choice, self.state.call.as_ref().map(|call| call.phase)) {
                (Choice::Answer, Some(CallPhase::Incoming)) => self.send(Command::Answer),
                (Choice::Decline, Some(CallPhase::Incoming)) => self.send(Command::Hangup),
                (Choice::HangUp, Some(CallPhase::Dialing | CallPhase::Active | CallPhase::Held)) => self.hang_up(),
                // With a call that came in the button is where the one to answer was: a double
                // click there is no wish to be muted.
                (Choice::Mute(muted), Some(CallPhase::Dialing | CallPhase::Active | CallPhase::Held)) => {
                    if self.shown().is_some_and(|t| !t.incoming || t.connected.is_some_and(|since| since.elapsed() >= MUTE_GRACE)) {
                        self.send(Command::Mute(muted));
                    }
                }
                (Choice::Close, Some(_)) => self.popup_closed = true,
                _ => {}
            }
            self.popup_preview = None;
        }
        if let Some(since) = self.popup_preview {
            match popup::PREVIEW.checked_sub(since.elapsed()) {
                Some(rest) if self.shows_settings(Section::Ringing) => ctx.request_repaint_after(rest),
                _ => self.popup_preview = None,
            }
        }
        let peer = self.partner().map(|peer| number_key(&number_of(&peer)));
        let picture = peer.and_then(|key| self.pictures_by_number.get(&key));
        self.caller_photo = picture.and_then(|(contact, link)| self.pictures.get(contact, link));
        match self.pictures.save_in() {
            Some(Duration::ZERO) => self.save_pictures(),
            Some(rest) => ctx.request_repaint_after(rest),
            None => {}
        }
        // The popup comes, changes and goes when the main window is drawn, which it is not by
        // itself while it is minimised or covered.
        if self.popup_shown != self.popup_call() && ctx.input(|i| i.viewport().visible()) == Some(false) {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            ctx.request_repaint();
        }
    }

    /// The popup for a call, a small window above all others in a corner of the
    /// main screen. It does not take the keyboard from the program the user works with.
    pub fn call_popup(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let content = self.popup_call();
        if let (Some(corner), Some(shown)) = (self.popup_corner, content.clone()) {
            // It slides in when it appears, and when the settings put it into another corner.
            if self.popup_shown.is_none() || self.popup_slide.as_ref().is_some_and(|slide| slide.corner != corner) {
                self.popup_slide = None;
            }
            let slide = self.popup_slide.get_or_insert_with(|| popup::Slide::new(corner));
            popup::show(ctx, frame, slide, shown, &self.popup_clicked);
            if self.popup_shown != content {
                ctx.request_repaint_of(popup::viewport());
            }
        }
        self.popup_shown = content;
    }

    pub fn place_call(&mut self) {
        let number = self.dial.trim().to_string();
        if !number.is_empty() && self.state.registered && self.state.call.is_none() {
            self.send(Command::Call(number));
            // The field is free again, e.g. for the number to transfer the call to.
            self.dial.clear();
        }
    }

    /// Takes over a new state and keeps the call history up to date.
    pub fn on_state(&mut self, new: Snapshot, ctx: &egui::Context) {
        for call in new.calls() {
            let connected = matches!(call.phase, CallPhase::Active | CallPhase::Held);
            if let Some(t) = self.tracked.iter_mut().find(|t| t.id == call.id) {
                t.peer = call.peer.clone(); // the name may arrive after the number
                if t.connected.is_none() && connected {
                    t.connected = Some(Instant::now());
                }
                continue;
            }
            self.popup_closed = false;
            self.tracked.push(Tracked {
                id: call.id,
                peer: call.peer.clone(),
                incoming: call.incoming,
                started: chrono::Local::now(),
                connected: connected.then(Instant::now),
                forwarded: false,
            });
            if call.phase == CallPhase::Incoming {
                // Make sure a ringing call is noticed. With the popup the window stays where
                // it is, so the user is not torn out of another program.
                self.page = Page::Phone;
                if self.popup_corner.is_none() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical));
            }
        }
        let (there, over) = std::mem::take(&mut self.tracked).into_iter().partition(|t| new.calls().any(|call| call.id == t.id));
        self.tracked = there;
        for t in over {
            self.add_to_history(t);
        }
        if self.state.call.is_some() && new.call.is_none() {
            self.lines.clear();
            self.call_asked = None;
            // The end of the call may be here before the word of the server that it was
            // handed over.
            let forwarded = std::mem::take(&mut self.handing_over);
            if let Some(t) = self.consulted.take() {
                self.add_to_history(Tracked { forwarded, ..t });
            }
        }
        self.state = new;
    }

    /// Follows the calls of an agent, of which SIP shows one only.
    pub fn on_call_event(&mut self, event: &cti::CallEvent) {
        if !self.acd || self.number.as_ref() != Some(&event.device) {
            return;
        }
        if self.state.call.is_none() && event.starts_call() {
            self.lines.clear(); // whatever is left of earlier calls is over
        }
        let change = self.lines.on_event(event);
        if change == Some(cti::Change::FirstLeft)
            && let Some(second) = self.consulted.take()
        {
            // The one consulted takes the place of the first in the call that SIP knows.
            self.send(Command::Partner(second.peer.clone()));
            let id = self.state.call.as_ref().map(|call| call.id);
            if let Some(t) = self.tracked.iter_mut().find(|t| Some(t.id) == id) {
                let first = std::mem::replace(t, Tracked { id: t.id, ..second });
                self.add_to_history(first);
            }
        }
        match self.lines.consultation() {
            Some((_, second)) => {
                let new = || Tracked { id: 0, peer: String::new(), incoming: false, started: chrono::Local::now(), connected: None, forwarded: false };
                let t = self.consulted.get_or_insert_with(new);
                (t.peer, t.connected) = (second.peer(), second.connected);
            }
            None => {
                if let Some(t) = self.consulted.take() {
                    self.handing_over = false;
                    self.add_to_history(Tracked { forwarded: change == Some(cti::Change::Transferred), ..t });
                }
            }
        }
    }

    /// Asks the telephone system to do something with a call, one thing at a time.
    fn ask(&mut self, request: Option<cti::Request>) {
        if self.waits_for_server() {
            return;
        }
        if let (Some(request), Some(tx)) = (request, &self.call_requests)
            && tx.try_send(request).is_ok()
        {
            self.call_asked = Some(Instant::now());
        }
    }

    /// Hands the call to this number without asking there first.
    fn transfer(&mut self, target: String) {
        if self.acd {
            self.lines.hands_over_to(&ua::dialable(&target));
            self.handing_over = true;
        }
        self.send(Command::Transfer(target));
    }

    fn waits_for_server(&self) -> bool {
        self.call_asked.is_some_and(|at| at.elapsed() < CALL_ANSWER)
    }

    /// The partner the user is connected with, of two.
    fn line_in_use(&self) -> Option<&cti::Line> {
        Some(self.lines.in_use_and_waiting()?.0)
    }

    /// The other side of the call that is shown.
    fn partner(&self) -> Option<String> {
        let call = self.state.call.as_ref()?;
        Some(self.line_in_use().map_or_else(|| call.peer.clone(), cti::Line::peer))
    }

    /// Ends the call that is shown. Somebody who waits meanwhile stays.
    pub fn hang_up(&mut self) {
        match self.lines.end_current() {
            Some(request) => self.ask(Some(request)),
            None => self.send(Command::Hangup),
        }
    }

    /// What is known about the call that is shown.
    pub fn shown(&self) -> Option<&Tracked> {
        let call = self.state.call.as_ref()?;
        self.tracked.iter().find(|t| t.id == call.id)
    }

    /// The card for two calls at once: who the user talks to, and who waits.
    fn consultation_card(&mut self, ui: &mut egui::Ui, call: &CallSnapshot) {
        let palette = Palette::of(ui);
        let Some((current, waiting)) = self.lines.in_use_and_waiting() else { return };
        let time = |line: &cti::Line| line.connected.map(|c| format_duration(c.elapsed())).unwrap_or_default();
        let elapsed = time(current);
        let (state, colour) = match current.state {
            cti::State::Dialing => (tr!("Ruft an ...", "Calling ...").to_string(), palette.accent),
            cti::State::Failed => (tr!("Nicht erreichbar", "Cannot be reached").to_string(), palette.amber),
            cti::State::Active if current.held => (trf!("Gehalten  {elapsed}", "On hold  {elapsed}"), palette.amber),
            cti::State::Active => (trf!("Im Gespräch  {elapsed}", "In a call  {elapsed}"), palette.accent),
        };
        let (name, waits) = (self.named(&current.peer()), self.named(&waiting.peer()));
        let elapsed = time(waiting);
        let (swap, transfer, end) = (self.lines.swap(), self.lines.transfer(), self.lines.end_current());
        let free = !self.waits_for_server();
        let frame = egui::Frame::new().fill(palette.surface).stroke(egui::Stroke::new(1.0, palette.border)).corner_radius(theme::RADIUS).inner_margin(10);
        frame.show(ui, |ui| {
            let width = PAD_WIDTH - 22.0;
            ui.set_width(width);
            ui.vertical_centered(|ui| {
                ui.add(egui::Label::new(theme::bold(&name).size(16.0)).truncate());
                ui.add_space(3.0);
                ui.label(egui::RichText::new(state).monospace().size(12.0).color(colour));
                ui.add_space(3.0);
                ui.add(egui::Label::new(egui::RichText::new(trf!("Wartet: {waits}  {elapsed}", "Waiting: {waits}  {elapsed}")).size(12.0).color(palette.amber)).truncate());
                ui.add_space(9.0);
                ui.horizontal(|ui| {
                    let mut tile = |icon, text: &str, enabled, lit, fill| {
                        let size = egui::vec2((width - 2.0 * KEY_GAP) / 3.0, 52.0);
                        ui.add_enabled_ui(enabled, |ui| Tile { sign: Sign::Icon(icon), caption: text, name: text, lit, fill }.show(ui, size)).inner
                    };
                    if tile(ICON_SWAP_CALLS, tr!("Makeln", "Swap"), free && swap.is_some(), false, None).clicked() {
                        self.ask(swap);
                    }
                    let (icon, text) = if call.muted { (ICON_MIC, tr!("Ton an", "Unmute")) } else { (ICON_MIC_OFF, tr!("Stumm", "Mute")) };
                    if tile(icon, text, true, call.muted, None).clicked() {
                        self.send(Command::Mute(!call.muted));
                    }
                    // Without a way to end the one call only, it has to be clear that both end.
                    let (text, hint) = match &end {
                        Some(_) => (tr!("Auflegen", "Hang up"), trf!("Zurück zu {waits}", "Back to {waits}")),
                        None => (tr!("Beide beenden", "End both"), tr!("Beendet beide Anrufe", "Ends both calls").to_string()),
                    };
                    if tile(ICON_CALL_END, text, free || end.is_none(), false, Some(theme::REJECT)).on_hover_text(hint).clicked() {
                        self.hang_up();
                    }
                });
                ui.add_space(KEY_GAP);
                self.level_bars.show(ui, call.levels.as_deref(), call.muted, width);
                ui.add_space(KEY_GAP);
                let button = egui::Button::new(tr!("Beide verbinden", "Connect them")).min_size(egui::vec2(width, 28.0));
                if ui.add_enabled(free && transfer.is_some(), button).on_hover_text(trf!("Verbindet {waits} mit {name}", "Connects {waits} with {name}")).clicked() {
                    self.handing_over = true;
                    self.ask(transfer);
                }
            });
        });
    }

    /// What can be done with the number in the field during a call.
    fn hand_over_buttons(&mut self, ui: &mut egui::Ui, active: bool, width: f32) {
        let target = self.dial.trim().to_string();
        if !self.acd || target.is_empty() {
            let label = match (target.is_empty(), self.acd) {
                (true, true) => tr!("Rückfrage, Vermitteln: Nummer eingeben", "Consult, transfer: enter the number").to_string(),
                (true, false) => tr!("Vermitteln: Nummer eingeben", "Transfer: enter the number").to_string(),
                _ => trf!("Vermitteln an {target}", "Transfer to {target}"),
            };
            if ui.add_enabled(!target.is_empty(), egui::Button::new(label).truncate().min_size(egui::vec2(width, 28.0))).clicked() {
                self.transfer(target);
                self.dial.clear();
            }
            return;
        }
        ui.horizontal(|ui| {
            let size = egui::vec2((width - KEY_GAP) / 2.0, 28.0);
            let can = active && self.lines.can_consult() && self.call_requests.is_some() && !self.waits_for_server();
            let why = if active { tr!("Die Telefonanlage lässt das gerade nicht zu", "The PBX does not allow it now") } else { tr!("Erst den Anruf fortsetzen", "Resume the call first") };
            let consult = ui.add_enabled(can, egui::Button::new(tr!("Rückfrage", "Consult")).min_size(size));
            let consult = consult.on_hover_text(trf!("Ruft {target} an, der Anruf wartet so lange", "Calls {target} while the call waits")).on_disabled_hover_text(why);
            let transfer = ui.add(egui::Button::new(tr!("Vermitteln", "Transfer")).min_size(size));
            let transfer = transfer.on_hover_text(trf!("Gibt den Anruf ohne Rückfrage an {target}", "Hands the call to {target} without asking"));
            if consult.clicked() {
                self.handing_over = false;
                let request = self.lines.consult(&ua::dialable(&target));
                self.ask(request);
                self.dial.clear();
            } else if transfer.clicked() {
                self.transfer(target);
                self.dial.clear();
            }
        });
    }

    pub fn call_card(&mut self, ui: &mut egui::Ui, call: &CallSnapshot) {
        if self.lines.consultation().is_some() {
            return self.consultation_card(ui, call);
        }
        // When the one consulted hangs up, the telephone system may leave the first on hold.
        let retrieve = self.lines.retrieve().filter(|_| call.phase == CallPhase::Active);
        let phase = if retrieve.is_some() { CallPhase::Held } else { call.phase };
        let palette = Palette::of(ui);
        let frame = egui::Frame::new().fill(palette.surface).stroke(egui::Stroke::new(1.0, palette.border)).corner_radius(theme::RADIUS).inner_margin(10);
        frame.show(ui, |ui| {
            let width = PAD_WIDTH - 22.0;
            ui.set_width(width);
            ui.vertical_centered(|ui| {
                ui.label(theme::bold(self.named(&call.peer)).size(16.0));
                ui.add_space(3.0);
                let elapsed = self.shown().and_then(|t| t.connected).map(|c| format_duration(c.elapsed())).unwrap_or_default();
                let (text, colour) = match phase {
                    CallPhase::Incoming => (tr!("Eingehender Anruf", "Incoming call").to_string(), palette.accent),
                    CallPhase::Dialing => (tr!("Ruft an ...", "Calling ...").to_string(), palette.accent),
                    CallPhase::Active => (trf!("Im Gespräch  {elapsed}", "In a call  {elapsed}"), palette.accent),
                    CallPhase::Held => (trf!("Gehalten  {elapsed}", "On hold  {elapsed}"), palette.amber),
                };
                ui.label(egui::RichText::new(text).monospace().size(12.0).color(colour));
                if let Some(queue) = &call.queue {
                    ui.add(egui::Label::new(egui::RichText::new(trf!("über {queue}", "through {queue}")).weak().small()).truncate());
                }
                if let Some(codec) = &call.codec {
                    ui.label(egui::RichText::new(codec.to_string()).weak().small());
                }
                ui.add_space(9.0);
                ui.horizontal(|ui| {
                    let mut tile = |icon, text: &str, lit, fill, count: f32| {
                        let size = egui::vec2((width - (count - 1.0) * KEY_GAP) / count, 52.0);
                        Tile { sign: Sign::Icon(icon), caption: text, name: text, lit, fill }.show(ui, size).clicked()
                    };
                    match phase {
                        CallPhase::Incoming => {
                            if tile(ICON_CALL, tr!("Annehmen", "Answer"), false, Some(theme::CONFIRM), 2.0) {
                                self.send(Command::Answer);
                            }
                            if tile(ICON_CALL_END, tr!("Ablehnen", "Decline"), false, Some(theme::REJECT), 2.0) {
                                self.send(Command::Hangup);
                            }
                        }
                        CallPhase::Dialing => {
                            let (icon, text) = if call.muted { (ICON_MIC, tr!("Ton an", "Unmute")) } else { (ICON_MIC_OFF, tr!("Stumm", "Mute")) };
                            if tile(icon, text, call.muted, None, 2.0) {
                                self.send(Command::Mute(!call.muted));
                            }
                            if tile(ICON_CALL_END, tr!("Abbrechen", "Cancel"), false, Some(theme::REJECT), 2.0) {
                                self.send(Command::Hangup);
                            }
                        }
                        CallPhase::Active | CallPhase::Held => {
                            let held = phase == CallPhase::Held;
                            let (icon, text) = if held { (ICON_PLAY_ARROW, tr!("Fortsetzen", "Resume")) } else { (ICON_PAUSE, tr!("Halten", "Hold")) };
                            if tile(icon, text, held, None, 3.0) {
                                match &retrieve {
                                    Some(_) => self.ask(retrieve.clone()),
                                    None => self.send(if held { Command::Resume } else { Command::Hold }),
                                }
                            }
                            let (icon, text) = if call.muted { (ICON_MIC, tr!("Ton an", "Unmute")) } else { (ICON_MIC_OFF, tr!("Stumm", "Mute")) };
                            if tile(icon, text, call.muted, None, 3.0) {
                                self.send(Command::Mute(!call.muted));
                            }
                            if tile(ICON_CALL_END, tr!("Auflegen", "Hang up"), false, Some(theme::REJECT), 3.0) {
                                self.send(Command::Hangup);
                            }
                        }
                    }
                });
                if matches!(call.phase, CallPhase::Active | CallPhase::Held) {
                    ui.add_space(KEY_GAP);
                    self.level_bars.show(ui, call.levels.as_deref(), call.muted, width);
                    ui.add_space(KEY_GAP);
                    self.hand_over_buttons(ui, phase == CallPhase::Active, width);
                }
            });
        });
    }
}
