//! The window's logic, and its pages drawn without a window.
//!
//! This file has what several tests need; the tests are in the modules below.

mod books;
mod calls;
mod contacts;
mod dial;
mod history;
mod own_status;
#[cfg(windows)]
mod real_windows;
mod startup;
mod window;

use eframe::egui;
use miphone::cti;
use miphone::micollab::{self, Contact};
use miphone::ua::Command;
use tokio::sync::mpsc;

use crate::history::number_of;
use crate::App;

fn contact(first: &str, last: &str, number: &str) -> Contact {
    Contact {
        id: format!("{first}-{last}"),
        first_name: first.into(),
        last_name: last.into(),
        department: "Vertrieb".into(),
        phones: vec![micollab::Phone { number: number.into(), label: "Work".into() }],
        ..Contact::default()
    }
}

/// The texts of a picture and where they are.
fn texts(output: &egui::FullOutput) -> Vec<(String, egui::Pos2)> {
    let text = |clipped: &egui::epaint::ClippedShape| if let egui::Shape::Text(text) = &clipped.shape { Some((text.galley.text().to_string(), text.visual_bounding_rect().center())) } else { None };
    output.shapes.iter().filter_map(text).collect()
}

/// The phone page without a window, operated by mouse and keyboard.
struct PhonePage {
    app: App,
    ctx: egui::Context,
    time: f64,
    pointer: egui::Pos2,
    /// The texts of the last picture and where they are.
    texts: Vec<(String, egui::Pos2)>,
    commands: mpsc::Receiver<Command>,
    /// The user's name with its menu is drawn above the page.
    header: bool,
    /// The window is in use, not another program.
    focused: bool,
}

impl PhonePage {
    fn new(variant: &str) -> PhonePage {
        let ctx = egui::Context::default();
        let mut app = App::empty(&eframe::CreationContext::_new_kittest(ctx.clone()));
        ctx.set_zoom_factor(1.0);
        app.enter_demo(variant);
        let (tx, commands) = mpsc::channel(16);
        app.commands = Some(tx);
        let mut page = PhonePage { app, ctx, time: 0.0, pointer: egui::pos2(5.0, 5.0), texts: Vec::new(), commands, header: false, focused: true };
        page.draw(0.1, vec![]);
        page.draw(0.1, vec![]);
        page
    }

    fn draw(&mut self, seconds: f64, events: Vec<egui::Event>) {
        self.time += seconds;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(340.0, 590.0));
        let input = egui::RawInput { screen_rect: Some(screen), time: Some(self.time), events, focused: self.focused, ..Default::default() };
        let (app, header) = (&mut self.app, self.header);
        let mut output = self.ctx.run_ui(input, |ui| {
            if header {
                egui::Panel::top("header").exact_size(54.0).show(ui, |ui| app.own_lines(ui));
            }
            egui::CentralPanel::default().show(ui, |ui| app.phone_page(ui));
        });
        output.textures_delta.clear(); // nothing is drawn for real
        self.texts = texts(&output);
    }

    fn shows(&self, text: &str) -> bool {
        self.texts.iter().any(|(shown, _)| shown == text)
    }

    fn point_at(&mut self, text: &str) {
        self.pointer = self.texts.iter().find(|(shown, _)| shown == text).unwrap_or_else(|| panic!("{text:?} is not shown")).1;
        self.draw(0.1, vec![egui::Event::PointerMoved(self.pointer)]);
        // What opens under a moved pointer is drawn one picture later.
        self.draw(0.1, vec![]);
    }

    fn button(&mut self, pressed: bool, seconds: f64) {
        let event = egui::Event::PointerButton { pos: self.pointer, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        self.draw(seconds, vec![event]);
    }

    fn click(&mut self, text: &str) {
        self.point_at(text);
        self.button(true, 0.1);
        self.button(false, 0.1);
        self.draw(0.1, vec![]);
    }

    fn type_text(&mut self, text: &str) {
        self.draw(0.1, vec![egui::Event::Text(text.into())]);
        self.draw(0.1, vec![]);
        self.draw(0.1, vec![]);
    }
}

fn call_event(name: &str, cause: &str, call: &str, primary: &str, features: u32, other: &str) -> cti::CallEvent {
    let event = serde_json::json!({ "EVENT__NAME": name, "EVENT_CAUSE_TEXT": cause, "SESSION_ID": call, "PRIMARY_CALL_ID": primary, "THIS_DEVICE_NUM": "1000",
        "ALLOWED_FEATURES": features.to_string(), "DI2_OTHER_DEVICE_DN": other, "DI2_OTHER_DEVICE_NAME": other });
    cti::CallEvent::parse(&event).unwrap()
}

/// The page of an agent with a call, and what the server is asked for.
fn agent_page(variant: &str) -> (PhonePage, mpsc::Receiver<cti::Request>) {
    let mut page = PhonePage::new(variant);
    assert!(page.app.store.is_none() && !page.app.store_usable, "a test must not write into the real history");
    page.app.history.clear();
    let (tx, requests) = mpsc::channel(4);
    (page.app.number, page.app.acd, page.app.call_requests) = (Some("1000".into()), true, Some(tx));
    page.draw(0.1, vec![]);
    page.draw(0.1, vec![]);
    (page, requests)
}

fn asked_for(requests: &mut mpsc::Receiver<cti::Request>) -> Option<(String, String)> {
    requests.try_recv().ok().map(|r| (r.session, r.body["feature"].as_str().unwrap().to_string()))
}

fn written(app: &App) -> Vec<(String, bool)> {
    app.history.iter().map(|e| (number_of(&e.peer), e.answered)).collect()
}
