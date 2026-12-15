//! The popup for an incoming call: a small window of its own in a corner of the main screen.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use egui_material_icons::icons::{ICON_CALL, ICON_CALL_END};
use miphone::tr;

use crate::number_of;
use crate::theme::{self, Palette, Sign, Tile};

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
}

/// How long the settings show the popup as a sample.
pub const PREVIEW: Duration = Duration::from_secs(4);

const SIZE: egui::Vec2 = egui::vec2(290.0, 146.0);
/// Distance to the edges of the screen.
const MARGIN: f32 = 12.0;

/// What was clicked in the popup, until the main window takes it.
pub type Clicked = Arc<Mutex<Option<Choice>>>;

/// Shows the popup for this caller, written as `Name (number)` or just the number.
///
/// The window is drawn by itself ("deferred") rather than as part of the main one: only such
/// a window can be opened while the main one is minimised. An immediate one ends the program
/// then, as eframe has no way to make its window at that moment.
pub fn show(ctx: &egui::Context, frame: &eframe::Frame, corner: Corner, peer: String, clicked: &Clicked) {
    let id = egui::ViewportId::from_hash_of("call_popup");
    let mut builder = egui::ViewportBuilder::default()
        .with_title(tr!("Eingehender Anruf – miphone", "Incoming call – miphone"))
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
        let scale = ctx.input(|i| i.raw.viewports.get(&id).and_then(|popup| popup.native_pixels_per_point)).unwrap_or(scale);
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
        let choice = egui::CentralPanel::default().frame(frame).show(ui, |ui| contents(ui, &peer)).inner;
        if choice.is_some() {
            *clicked.lock().unwrap() = choice;
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
        }
    });
}

fn contents(ui: &mut egui::Ui, peer: &str) -> Option<Choice> {
    let palette = Palette::of(ui);
    let number = number_of(peer);
    let name = peer.strip_suffix(&format!("({number})")).unwrap_or(peer).trim();
    ui.spacing_mut().item_spacing = egui::vec2(8.0, 4.0);
    ui.label(egui::RichText::new(tr!("Eingehender Anruf", "Incoming call")).size(11.0).color(palette.accent));
    ui.add(egui::Label::new(theme::bold(name).size(16.0)).truncate().selectable(false));
    // A caller without a name is shown by the number alone.
    ui.add(egui::Label::new(egui::RichText::new(if name == number { "" } else { &number }).monospace().size(12.0).color(palette.soft)).truncate().selectable(false));
    ui.add_space(4.0);
    let size = egui::vec2((ui.available_width() - 8.0) / 2.0, ui.available_height());
    ui.horizontal(|ui| {
        let mut tile = |icon, text: &str, fill| Tile { sign: Sign::Icon(icon), caption: text, name: text, lit: false, fill: Some(fill) }.show(ui, size).clicked();
        let answer = tile(ICON_CALL, tr!("Annehmen", "Answer"), theme::CONFIRM);
        let decline = tile(ICON_CALL_END, tr!("Ablehnen", "Decline"), theme::REJECT);
        if answer {
            Some(Choice::Answer)
        } else if decline {
            Some(Choice::Decline)
        } else {
            None
        }
    })
    .inner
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
    fn click(peer: &str, text: &str) -> Option<Choice> {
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
            let mut output = ctx.run_ui(input, |ui| choice = choice.or(contents(ui, peer)));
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
        assert_eq!(click("Erika Muster (1001)", tr!("Annehmen", "Answer")), Some(Choice::Answer));
        assert_eq!(click("Erika Muster (1001)", tr!("Ablehnen", "Decline")), Some(Choice::Decline));
        // Name and number stand apart, a number without a name alone.
        assert_eq!(click("Erika Muster (1001)", "Erika Muster"), None);
        assert_eq!(click("Erika Muster (1001)", "1001"), None);
        assert_eq!(click("0170 1234567", "0170 1234567"), None);
    }
}
