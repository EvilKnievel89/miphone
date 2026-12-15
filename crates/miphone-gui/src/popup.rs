//! The popup for a call that came in: a small window of its own in a corner of the main
//! screen, from the ringing to the end of the call.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use egui_material_icons::icons::{ICON_CALL, ICON_CALL_END, ICON_CLOSE, ICON_MIC, ICON_MIC_OFF};
use miphone::{tr, trf};

use crate::theme::{self, Palette, Sign, Tile};
use crate::{format_duration, number_of};

/// The corner of the main screen the popup appears in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight];

    /// Where a window of this size stands in this corner of the area.
    fn place(self, area: egui::Rect, size: egui::Vec2, margin: f32) -> egui::Pos2 {
        let area = area.shrink(margin);
        let (left, right) = (area.left(), area.right() - size.x);
        let (top, bottom) = (area.top(), area.bottom() - size.y);
        match self {
            Corner::TopLeft => egui::pos2(left, top),
            Corner::TopRight => egui::pos2(right, top),
            Corner::BottomLeft => egui::pos2(left, bottom),
            Corner::BottomRight => egui::pos2(right, bottom),
        }
    }
}

/// How the choice is stored; `None` is no popup.
pub fn to_setting(corner: Option<Corner>) -> &'static str {
    match corner {
        Some(Corner::TopLeft) => "top-left",
        Some(Corner::TopRight) => "top-right",
        Some(Corner::BottomLeft) => "bottom-left",
        Some(Corner::BottomRight) => "bottom-right",
        None => "off",
    }
}

/// The stored choice. One that is missing or unknown is the default, not "off".
pub fn from_setting(name: Option<&str>) -> Option<Corner> {
    if name == Some(to_setting(None)) {
        return None;
    }
    Some(Corner::ALL.into_iter().find(|corner| name == Some(to_setting(Some(*corner)))).unwrap_or_default())
}

/// The choice as the settings show it.
pub fn label(corner: Option<Corner>) -> &'static str {
    match corner {
        Some(Corner::TopLeft) => tr!("Oben links", "Top left"),
        Some(Corner::TopRight) => tr!("Oben rechts", "Top right"),
        Some(Corner::BottomLeft) => tr!("Unten links", "Bottom left"),
        Some(Corner::BottomRight) => tr!("Unten rechts", "Bottom right"),
        None => tr!("Kein Popup", "No popup"),
    }
}

/// What the user clicked in the popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Answer,
    Decline,
    /// Mutes the microphone or switches it on again.
    Mute(bool),
    HangUp,
    /// Closes the popup for the rest of the call, which goes on.
    Close,
}

/// What the popup shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Content {
    /// The caller, written as `Name (number)` or just the number.
    pub peer: String,
    /// `None` while it rings.
    pub talk: Option<Talk>,
}

/// The call once it was answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Talk {
    pub since: Instant,
    pub held: bool,
    pub muted: bool,
}

/// How long the settings show the popup as a sample.
pub const PREVIEW: Duration = Duration::from_secs(4);

const SIZE: egui::Vec2 = egui::vec2(290.0, 146.0);
/// Distance to the edges of the screen.
const MARGIN: f32 = 12.0;

/// What was clicked in the popup, until the main window takes it.
pub type Clicked = Arc<Mutex<Option<Choice>>>;

/// Where the popup is known to egui.
pub fn viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("call_popup")
}

/// Shows the popup.
///
/// The window is drawn by itself ("deferred") rather than as part of the main one: only such
/// a window can be opened while the main one is minimised. An immediate one ends the program
/// then, as eframe has no way to make its window at that moment.
pub fn show(ctx: &egui::Context, frame: &eframe::Frame, corner: Corner, content: Content, clicked: &Clicked) {
    let id = viewport();
    let mut builder = egui::ViewportBuilder::default()
        .with_title(tr!("Anruf – miphone", "Call – miphone"))
        .with_decorations(false)
        .with_resizable(false)
        .with_inner_size(SIZE)
        .with_always_on_top()
        .with_active(false)
        .with_taskbar(false)
        .with_window_type(egui::X11WindowType::Notification);
    if let Some((area, scale)) = main_screen(frame) {
        // The area is in pixels, the window is placed in points: in those of the screen the
        // window is on, which is known once it is there.
        let actual = ctx.input(|i| i.raw.viewports.get(&id).and_then(|popup| popup.native_pixels_per_point));
        if actual.is_none() {
            // The window is made before the next picture; then its place may need correcting.
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let scale = actual.unwrap_or(scale);
        let points = scale * ctx.zoom_factor();
        builder = builder.with_position(corner.place(area / points, SIZE, MARGIN));
    }
    let clicked = clicked.clone();
    ctx.show_viewport_deferred(id, builder, move |ui, _class| {
        let palette = Palette::of(ui);
        let frame = egui::Frame::new().fill(palette.raised).inner_margin(12);
        // Windows draws a line around the window itself.
        #[cfg(not(windows))]
        let frame = frame.stroke(egui::Stroke::new(1.0, palette.border));
        let choice = egui::CentralPanel::default().frame(frame).show(ui, |ui| contents(ui, &content)).inner;
        if choice.is_some() {
            *clicked.lock().unwrap() = choice;
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
        }
    });
}

fn contents(ui: &mut egui::Ui, content: &Content) -> Option<Choice> {
    let palette = Palette::of(ui);
    let number = number_of(&content.peer);
    let name = content.peer.strip_suffix(&format!("({number})")).unwrap_or(&content.peer).trim();
    ui.spacing_mut().item_spacing = egui::vec2(8.0, 4.0);
    let mut choice = None;

    let (state, colour) = match &content.talk {
        None => (tr!("Eingehender Anruf", "Incoming call").to_string(), palette.accent),
        Some(talk) => {
            ui.ctx().request_repaint_after(Duration::from_millis(500)); // keeps the timer running
            let elapsed = format_duration(talk.since.elapsed());
            if talk.held { (trf!("Gehalten  {elapsed}", "On hold  {elapsed}"), palette.amber) } else { (trf!("Im Gespräch  {elapsed}", "In a call  {elapsed}"), palette.accent) }
        }
    };
    let line = ui.add(egui::Label::new(egui::RichText::new(state).size(11.0).color(colour)).selectable(false));
    // A ringing call has to be answered or declined; one in progress may go on without the popup.
    if content.talk.is_some() {
        let place = egui::Rect::from_center_size(egui::pos2(ui.max_rect().right() - 6.0, line.rect.center().y), egui::vec2(22.0, 22.0));
        let label = tr!("Popup schließen, das Gespräch geht weiter", "Close the popup, the call goes on");
        let close = ui.interact(place, ui.scope_id().with("close"), egui::Sense::click()).on_hover_text(label);
        close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        theme::icon_at(ui, place.center(), ICON_CLOSE, 15.0, if close.hovered() || close.has_focus() { palette.accent } else { palette.soft });
        if close.clicked() {
            choice = Some(Choice::Close);
        }
    }
    ui.add(egui::Label::new(theme::bold(name).size(16.0)).truncate().selectable(false));
    // A caller without a name is shown by the number alone.
    ui.add(egui::Label::new(egui::RichText::new(if name == number { "" } else { &number }).monospace().size(12.0).color(palette.soft)).truncate().selectable(false));
    ui.add_space(4.0);

    let size = egui::vec2((ui.available_width() - 8.0) / 2.0, ui.available_height());
    ui.horizontal(|ui| {
        let mut tile = |icon, text: &str, lit, fill, meaning| {
            if (Tile { sign: Sign::Icon(icon), caption: text, name: text, lit, fill }).show(ui, size).clicked() {
                choice = Some(meaning);
            }
        };
        match &content.talk {
            None => {
                tile(ICON_CALL, tr!("Annehmen", "Answer"), false, Some(theme::CONFIRM), Choice::Answer);
                tile(ICON_CALL_END, tr!("Ablehnen", "Decline"), false, Some(theme::REJECT), Choice::Decline);
            }
            Some(talk) => {
                let (icon, text) = if talk.muted { (ICON_MIC, tr!("Ton an", "Unmute")) } else { (ICON_MIC_OFF, tr!("Stumm", "Mute")) };
                tile(icon, text, talk.muted, None, Choice::Mute(!talk.muted));
                tile(ICON_CALL_END, tr!("Auflegen", "Hang up"), false, Some(theme::REJECT), Choice::HangUp);
            }
        }
    });
    choice
}

/// The main screen in pixels, on Windows without the taskbar, and its scale. `None` where
/// programs are not told, as on Wayland.
fn main_screen(frame: &eframe::Frame) -> Option<(egui::Rect, f32)> {
    let monitor = frame.winit_window()?.primary_monitor()?;
    let (position, size) = (monitor.position(), monitor.size());
    let whole = egui::Rect::from_min_size(egui::pos2(position.x as f32, position.y as f32), egui::vec2(size.width as f32, size.height as f32));
    #[cfg(windows)]
    let whole = work_area().unwrap_or(whole);
    Some((whole, monitor.scale_factor() as f32))
}

/// The part of the main screen that the taskbar leaves free.
#[cfg(windows)]
fn work_area() -> Option<egui::Rect> {
    use std::ffi::c_void;
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct MonitorInfo {
        size: u32,
        monitor: [Point; 2],
        work: [Point; 2],
        flags: u32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MonitorFromPoint(point: Point, flags: u32) -> *mut c_void;
        fn GetMonitorInfoW(monitor: *mut c_void, info: *mut MonitorInfo) -> i32;
    }
    const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
    let mut info = MonitorInfo { size: size_of::<MonitorInfo>() as u32, ..MonitorInfo::default() };
    // SAFETY: the structures are laid out as MONITORINFO and POINT, the size is filled in, and
    // `info` lives through the call. The main screen always holds the point 0, 0.
    let found = unsafe { GetMonitorInfoW(MonitorFromPoint(Point::default(), MONITOR_DEFAULTTOPRIMARY), &mut info) };
    let [min, max] = info.work;
    (found != 0).then(|| egui::Rect::from_min_max(egui::pos2(min.x as f32, min.y as f32), egui::pos2(max.x as f32, max.y as f32)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stands_in_the_corner_chosen() {
        // A screen whose taskbar is at the left.
        let area = egui::Rect::from_min_max(egui::pos2(60.0, 0.0), egui::pos2(1920.0, 1080.0));
        let place = |corner: Corner| corner.place(area, egui::vec2(300.0, 100.0), 10.0);
        assert_eq!(place(Corner::TopLeft), egui::pos2(70.0, 10.0));
        assert_eq!(place(Corner::TopRight), egui::pos2(1610.0, 10.0));
        assert_eq!(place(Corner::BottomLeft), egui::pos2(70.0, 970.0));
        assert_eq!(place(Corner::BottomRight), egui::pos2(1610.0, 970.0));
    }

    #[test]
    fn corner_survives_storage() {
        for corner in Corner::ALL.into_iter().map(Some).chain([None]) {
            assert_eq!(from_setting(Some(to_setting(corner))), corner);
        }
        // Never chosen, or by a newer version: the popup is there.
        assert_eq!(from_setting(None), Some(Corner::BottomRight));
        assert_eq!(from_setting(Some("centre")), Some(Corner::BottomRight));
    }

    /// Draws the popup and clicks on this text; returns what came of it.
    fn click(peer: &str, talk: Option<Talk>, text: &str) -> Option<Choice> {
        let content = Content { peer: peer.into(), talk };
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut at = egui::Pos2::ZERO;
        let mut choice = None;
        for step in 0..5 {
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            let events = match step {
                2 => vec![egui::Event::PointerMoved(at)],
                3 => vec![button(true)],
                4 => vec![button(false)],
                _ => vec![],
            };
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)), time: Some(step as f64 * 0.1), events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| choice = choice.or(contents(ui, &content)));
            output.textures_delta.clear();
            let shown = output.shapes.iter().find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(shape) if shape.galley.text() == text => Some(shape.visual_bounding_rect().center()),
                _ => None,
            });
            at = shown.unwrap_or_else(|| panic!("{text:?} is not shown"));
        }
        choice
    }

    #[test]
    fn answers_and_declines() {
        let click = |peer: &str, text: &str| click(peer, None, text);
        assert_eq!(click("Erika Muster (1001)", tr!("Annehmen", "Answer")), Some(Choice::Answer));
        assert_eq!(click("Erika Muster (1001)", tr!("Ablehnen", "Decline")), Some(Choice::Decline));
        // Name and number stand apart, a number without a name alone.
        assert_eq!(click("Erika Muster (1001)", "Erika Muster"), None);
        assert_eq!(click("Erika Muster (1001)", "1001"), None);
        assert_eq!(click("0170 1234567", "0170 1234567"), None);
    }

    #[test]
    fn stays_during_the_call() {
        let talk = |held, muted| Some(Talk { since: Instant::now(), held, muted });
        let click = |talk, text: &str| click("Erika Muster (1001)", talk, text);
        assert_eq!(click(talk(false, false), tr!("Stumm", "Mute")), Some(Choice::Mute(true)));
        assert_eq!(click(talk(false, true), tr!("Ton an", "Unmute")), Some(Choice::Mute(false)));
        assert_eq!(click(talk(false, false), tr!("Auflegen", "Hang up")), Some(Choice::HangUp));
        assert_eq!(click(talk(false, false), ICON_CLOSE.codepoint), Some(Choice::Close));
        assert_eq!(click(talk(false, false), tr!("Im Gespräch  00:00", "In a call  00:00")), None);
        assert_eq!(click(talk(true, false), tr!("Gehalten  00:00", "On hold  00:00")), None);
    }
}
