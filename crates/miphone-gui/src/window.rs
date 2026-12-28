//! The main window itself: its title bar, edges, icon and place on the screen, and how it closes.

use std::time::{Duration, Instant};

use eframe::egui;
use miphone::tr;
use miphone::ua::Command;

use crate::theme::{self, Palette};
use crate::{place, App};

/// The program's icon. It holds a drawing of its own for each usual size.
pub const ICO: &[u8] = include_bytes!("../../../icon.ico");

/// The icon shown in the taskbar: the largest image of `icon.ico`.
pub fn window_icon() -> egui::IconData {
    largest_png_in_ico(ICO).and_then(|png| eframe::icon_data::from_png_bytes(png).ok()).unwrap_or_default()
}

/// The images in an ICO file with their width. Entries that point outside the file are left out.
fn images_in_ico(ico: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    let u16_at = |o: usize| Some(u16::from_le_bytes(ico.get(o..o + 2)?.try_into().ok()?));
    let u32_at = move |o: usize| Some(u32::from_le_bytes(ico.get(o..o + 4)?.try_into().ok()?) as usize);
    let count = u16_at(4).unwrap_or(0) as usize;
    (0..count).filter_map(move |i| {
        let entry = 6 + 16 * i;
        // A width of 0 stands for 256.
        let width = match *ico.get(entry)? {
            0 => 256,
            w => w as usize,
        };
        Some((width, ico.get(u32_at(entry + 12)?..)?.get(..u32_at(entry + 8)?)?))
    })
}

/// Finds the biggest PNG-encoded image in an ICO file. Large icon sizes are stored as PNG.
pub fn largest_png_in_ico(ico: &[u8]) -> Option<&[u8]> {
    images_in_ico(ico).filter(|(_, data)| data.starts_with(b"\x89PNG")).max_by_key(|(width, _)| *width).map(|(_, data)| data)
}

/// The 32-bit bitmap in an ICO file whose width is closest to `width`. The small icon sizes
/// are stored this way.
pub fn bitmap_in_ico(ico: &[u8], width: usize) -> Option<egui::ColorImage> {
    const HEADER: usize = 40;
    let is_bitmap = |data: &[u8]| data.starts_with(&(HEADER as u32).to_le_bytes()) && data.get(14..16) == Some(&[32, 0]);
    let (width, data) = images_in_ico(ico).filter(|(_, data)| is_bitmap(data)).min_by_key(|(w, _)| w.abs_diff(width))?;
    let pixels = data.get(HEADER..)?.get(..width * width * 4)?;
    // The rows are stored from the bottom up, the colours as blue, green, red.
    let rgba: Vec<u8> = pixels.chunks_exact(width * 4).rev().flat_map(|row| row.chunks_exact(4)).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    Some(egui::ColorImage::from_rgba_unmultiplied([width, width], &rgba))
}

/// How long the window stays open after the softphone signed off, for the rest of the sign-off.
const CLOSE_GRACE: Duration = Duration::from_millis(400);
/// The window closes after this time even if the sign-off got no answer.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

/// How long the main window has to stay as it is until its place is stored.
const WINDOW_SETTLED: Duration = Duration::from_secs(1);

impl App {
    /// Stores where the main window is once it has stayed there for a moment. Not only at the
    /// end, because the program does not get to that when Windows shuts down.
    pub fn update_window_place(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if self.demo {
            return;
        }
        let before = self.window_place.map(|(place, _)| place);
        let Some(place) = frame.winit_window().and_then(|window| place::of(window, before)) else { return };
        if before != Some(place) {
            self.window_place = Some((place, Instant::now()));
        }
        if self.window_stored == Some(place) || self.store.is_none() {
            return;
        }
        match self.window_place.and_then(|(_, since)| WINDOW_SETTLED.checked_sub(since.elapsed())) {
            Some(wait) => ctx.request_repaint_after(wait),
            None => self.store_window_place(),
        }
    }

    /// Writes the place of the main window to the store. After a reset there is none, and
    /// this does not make a new one.
    pub fn store_window_place(&mut self) {
        let (Some(store), Some((place, _))) = (&self.store, self.window_place) else { return };
        if self.window_stored != Some(place) {
            // Not worth a message if it fails, nor another attempt before the next move.
            let _ = store.save_window(&place);
            self.window_stored = Some(place);
        }
    }

    /// Closing the window signs off like "Abmelden", which takes a moment. The window stays
    /// open with a notice until that is done, so it does not look as if nothing happened.
    pub fn handle_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && self.closing.is_none() && self.logged_in && self.commands.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.closing = Some(Instant::now());
            self.send(Command::Quit);
        }
        // A second request to close, by us below or by an impatient user, goes through.
        let Some(since) = self.closing else { return };
        if self.demo {
            return; // the demo only shows the notice
        }
        // After the telephone system, the MiCollab server is told as well; leave it a moment.
        let done = self.signed_off.is_some_and(|at| at.elapsed() >= CLOSE_GRACE) || since.elapsed() >= CLOSE_TIMEOUT;
        if done {
            self.commands = None;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    /// The notice in the middle of the window while it is closing.
    pub fn closing_notice(&self, ctx: &egui::Context) {
        if self.closing.is_none() {
            return;
        }
        egui::Modal::new(egui::Id::unique("closing")).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                ui.add(egui::Spinner::new().size(22.0));
                ui.add_space(6.0);
                let text = if self.restart.is_some() { tr!("Wird neu gestartet ...", "Restarting ...") } else { tr!("Wird beendet ...", "Closing ...") };
                ui.label(egui::RichText::new(text).size(16.0));
                ui.add_space(6.0);
            });
        });
    }
}

/// Height of the title bar the windows draw themselves.
pub const TITLE_BAR_HEIGHT: f32 = 36.0;

/// The title bar of a window, in place of the one the system would draw: icon and title,
/// and the buttons to minimise, maximise and close. Dragging it moves the window, a double
/// click maximises it. It has to be the first panel of the window.
pub fn title_bar(ui: &mut egui::Ui, title: &str) {
    // In the colour of sidebar and header, so the bar is part of them and not a frame around them.
    let frame = egui::Frame::new().fill(Palette::of(ui).chrome);
    egui::Panel::top("title_bar").show_separator_line(false).exact_size(TITLE_BAR_HEIGHT).resizable(false).frame(frame).show(ui, |ui| {
        let ctx = ui.ctx().clone();
        let rect = ui.max_rect();
        let (maximized, focused) = ui.input(|input| (input.viewport().maximized.unwrap_or(false), input.viewport().focused.unwrap_or(true)));

        // Added first, so the buttons that follow lie on top of it.
        let bar = ui.interact(rect, ui.scope_id().with("drag"), egui::Sense::click_and_drag());
        if bar.double_clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        } else if bar.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }

        // One pixel of the picture on one of the screen, or its thin frame gets lost in places.
        use egui::emath::GuiRounding as _;
        let scale = ctx.pixels_per_point();
        let picture = title_icon(&ctx, (18.0 * scale).round() as usize);
        let size = picture.size_vec2() / scale;
        let corner = (egui::pos2(rect.left() + 20.0, rect.center().y) - size / 2.0).round_to_pixels(scale);
        let icon = egui::Rect::from_min_size(corner, size);
        ui.painter().image(picture.id(), icon, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
        // A window in the background has a paler title, as the system's title bars do. A new dialog
        // is not in front yet: it gets there by being shown after its second picture, see `is_drawn`.
        let new = ctx.viewport_id() != egui::ViewportId::ROOT && ctx.cumulative_frame_nr() < 2;
        let colour = if focused || new { ui.visuals().text_color() } else { ui.visuals().weak_text_color() };
        let buttons = 3.0 * TITLE_BUTTON_WIDTH;
        let text = ui.painter().layout_no_wrap(title.to_owned(), egui::FontId::proportional(13.0), colour);
        let clip = egui::Rect::from_min_max(egui::pos2(icon.right() + 8.0, rect.top()), egui::pos2(rect.right() - buttons - 8.0, rect.bottom()));
        ui.painter().with_clip_rect(clip).galley(egui::pos2(clip.left(), rect.center().y - text.size().y / 2.0), text, colour);

        let button = |index: f32| egui::Rect::from_min_max(egui::pos2(rect.right() - (index + 1.0) * TITLE_BUTTON_WIDTH, rect.top()), egui::pos2(rect.right() - index * TITLE_BUTTON_WIDTH, rect.bottom()));
        if title_button(ui, button(0.0), TitleButton::Close, tr!("Schließen", "Close")).clicked() {
            // Asks the window to close like the system's button does, see `handle_close`.
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let (icon, label) = if maximized { (TitleButton::Restore, tr!("Verkleinern", "Restore")) } else { (TitleButton::Maximise, tr!("Maximieren", "Maximise")) };
        if title_button(ui, button(1.0), icon, label).clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }
        if title_button(ui, button(2.0), TitleButton::Minimise, tr!("Minimieren", "Minimise")).clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
    });
}

/// Width of a button in the title bar.
const TITLE_BUTTON_WIDTH: f32 = 44.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TitleButton {
    Minimise,
    Maximise,
    Restore,
    Close,
}

/// One button of the title bar: flat, as high as the bar, and filled only under the
/// pointer; the one that closes the window turns red there. The signs are drawn as thin
/// lines, which stay sharper at this size than the glyphs of the icon font.
fn title_button(ui: &mut egui::Ui, rect: egui::Rect, kind: TitleButton, label: &str) -> egui::Response {
    let response = ui.interact(rect, ui.scope_id().with(kind), egui::Sense::click());
    let (hovered, pressed) = (response.hovered(), response.is_pointer_button_down_on());
    let closes = kind == TitleButton::Close;
    let fill = match (hovered, pressed, closes) {
        (_, true, true) => theme::REJECT.gamma_multiply(0.8),
        (true, _, true) => theme::REJECT,
        (_, true, false) => ui.visuals().widgets.active.weak_bg_fill,
        (true, _, false) => ui.visuals().widgets.hovered.weak_bg_fill,
        _ => egui::Color32::TRANSPARENT,
    };
    let colour = if closes && (hovered || pressed) { egui::Color32::WHITE } else { ui.visuals().text_color() };
    let painter = ui.painter();
    painter.rect_filled(rect, 0, fill);
    let stroke = egui::Stroke::new(1.0, colour);
    // On whole pixels, or the thin lines blur.
    let centre = egui::pos2(painter.round_to_pixel_center(rect.center().x), painter.round_to_pixel_center(rect.center().y));
    let half = 5.0;
    let square = |offset: egui::Vec2, half: f32| egui::Rect::from_center_size(centre + offset, egui::Vec2::splat(2.0 * half));
    match kind {
        TitleButton::Minimise => {
            painter.line_segment([centre - egui::vec2(half, 0.0), centre + egui::vec2(half, 0.0)], stroke);
        }
        TitleButton::Maximise => {
            painter.rect_stroke(square(egui::Vec2::ZERO, half), 0, stroke, egui::StrokeKind::Middle);
        }
        TitleButton::Restore => {
            // Two windows, one behind the other; the one in front hides part of the other.
            let (front, back) = (square(egui::vec2(-1.0, 1.0), half - 1.0), square(egui::vec2(1.0, -1.0), half - 1.0));
            painter.line_segment([back.left_top(), back.right_top()], stroke);
            painter.line_segment([back.right_top(), back.right_bottom()], stroke);
            painter.line_segment([back.left_top(), egui::pos2(back.left(), front.top())], stroke);
            painter.line_segment([back.right_bottom(), egui::pos2(front.right(), back.bottom())], stroke);
            painter.rect_stroke(front, 0, stroke, egui::StrokeKind::Middle);
        }
        TitleButton::Close => {
            painter.line_segment([centre - egui::Vec2::splat(half), centre + egui::Vec2::splat(half)], stroke);
            painter.line_segment([centre + egui::vec2(-half, half), centre + egui::vec2(half, -half)], stroke);
        }
    }
    response.on_hover_text(label)
}

/// The program's icon as a picture for the title bar, about `width` pixels wide. Loaded once
/// for each width, as the windows may be on screens with different scaling.
fn title_icon(ctx: &egui::Context, width: usize) -> egui::TextureHandle {
    let id = egui::Id::unique(("title_icon", width));
    if let Some(texture) = ctx.data(|data| data.get_temp::<egui::TextureHandle>(id)) {
        return texture;
    }
    let image = bitmap_in_ico(ICO, width).unwrap_or_default();
    let texture = ctx.load_texture("title_icon", image, egui::TextureOptions::NEAREST);
    ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
    texture
}

/// Whether a window beside the main one has been drawn already. Until then it stays hidden: Windows
/// would show it white for as long as its first picture takes, and without a graphics card that is
/// long enough to be seen.
pub fn is_drawn(ctx: &egui::Context, window: egui::ViewportId) -> bool {
    let drawn = !cfg!(windows) || ctx.input(|input| input.raw.viewports.contains_key(&window));
    if !drawn {
        ctx.request_repaint(); // the next picture shows it
    }
    drawn
}

/// What the frame of the system would do at the edges of a window: a thin line around it,
/// and edges and corners that resize it when dragged. A maximised window has neither.
pub fn window_edges(ctx: &egui::Context) {
    use egui::{CursorIcon, ResizeDirection};
    if ctx.input(|input| input.viewport().maximized.unwrap_or(false) || input.viewport().fullscreen.unwrap_or(false)) {
        return;
    }
    let window = ctx.content_rect();
    let viewport = ctx.viewport_id();
    // Windows rounds the corners and draws the line itself; elsewhere the line is drawn here.
    #[cfg(windows)]
    finish_windows();
    #[cfg(not(windows))]
    {
        let line = ctx.global_style().visuals.window_stroke.color;
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique(("window_outline", viewport)));
        ctx.layer_painter(layer).rect_stroke(window, 0, egui::Stroke::new(1.0, line), egui::StrokeKind::Inside);
    }

    // The corners reach further along the edges than the edges are deep, so they are easy to hit.
    const EDGE: f32 = 4.0;
    const CORNER: f32 = 12.0;
    let xs = [window.left(), window.left() + CORNER, window.right() - CORNER, window.right()];
    let ys = [window.top(), window.top() + CORNER, window.bottom() - CORNER, window.bottom()];
    let (left, right) = (window.left() + EDGE, window.right() - EDGE);
    let (top, bottom) = (window.top() + EDGE, window.bottom() - EDGE);
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1));
    let zones = [
        (ResizeDirection::North, CursorIcon::ResizeNorth, rect(xs[1], ys[0], xs[2], top)),
        (ResizeDirection::South, CursorIcon::ResizeSouth, rect(xs[1], bottom, xs[2], ys[3])),
        (ResizeDirection::West, CursorIcon::ResizeWest, rect(xs[0], ys[1], left, ys[2])),
        (ResizeDirection::East, CursorIcon::ResizeEast, rect(right, ys[1], xs[3], ys[2])),
        (ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest, rect(xs[0], ys[0], xs[1], top)),
        (ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest, rect(xs[0], ys[0], left, ys[1])),
        (ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast, rect(xs[2], ys[0], xs[3], top)),
        (ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast, rect(right, ys[0], xs[3], ys[1])),
        (ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest, rect(xs[0], bottom, xs[1], ys[3])),
        (ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest, rect(xs[0], ys[2], left, ys[3])),
        (ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast, rect(xs[2], bottom, xs[3], ys[3])),
        (ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast, rect(right, ys[2], xs[3], ys[3])),
    ];
    for (index, (direction, cursor, zone)) in zones.into_iter().enumerate() {
        // Areas of their own above everything else, so a press on an edge does not also
        // reach a button that lies under it.
        let area = egui::Area::new(egui::Id::unique(("window_edge", viewport, index))).order(egui::Order::Foreground).fixed_pos(zone.min).sense(egui::Sense::hover());
        let response = area.show(ctx, |ui| ui.allocate_response(zone.size(), egui::Sense::drag())).inner;
        if response.hovered() || response.dragged() {
            ctx.set_cursor_icon(cursor);
        }
        if response.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
        }
    }
}

/// Gives the program's windows what Windows gives by itself only to those with a frame of the
/// system: round corners, a thin line around them and a shadow. Versions before Windows 11 do not
/// know the first two and leave the corners square. It also puts their contents right, see
/// `show_sharply`.
#[cfg(windows)]
pub fn finish_windows() {
    use std::ffi::c_void;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumThreadWindows(thread: u32, callback: unsafe extern "system" fn(*mut c_void, isize) -> i32, parameter: isize) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(window: *mut c_void, attribute: u32, value: *const c_void, size: u32) -> i32;
    }
    unsafe extern "system" fn finish(window: *mut c_void, _parameter: isize) -> i32 {
        const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
        let round: u32 = 2; // DWMWCP_ROUND
        // SAFETY: the value is a u32 that lives through the call, and its size is given.
        unsafe { DwmSetWindowAttribute(window, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const round).cast(), size_of::<u32>() as u32) };
        show_sharply(window);
        1 // go on with the next window
    }
    // All windows are made by the thread that draws them, which is this one. Asking again
    // for a window that is finished already changes nothing, so no list of them is kept.
    // SAFETY: the callback matches what the function expects and uses nothing but its arguments.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), finish, 0) };
}

/// Lets a window be shown just as it is drawn. To give a window without a frame of the system its
/// shadow, winit moves the contents down by one row of pixels. The last row is then outside of the
/// window, and Windows squeezes the whole picture by one row, which blurs it, most of all halfway
/// down. So the contents are put back whenever Windows asks where they go. For the shadow, Windows
/// is told instead that its frame reaches one row into the window, where the contents cover it.
/// winit has a switch against the move, but eframe hands out only the main window, and one way for
/// all windows is enough.
///
/// Contents that are just as large as the window have a drawback while the user drags one of its
/// edges: Windows shows every new size before it is drawn, and until then stretches the last
/// picture (DirectX) or shows it further behind the edge (Vulkan), as if all hung on a rubber
/// band. If the two differ in size, it keeps them closer together. So the last row is left out for
/// as long as an edge is dragged; in Windows 11 the line around the window covers it. It is not
/// left out for good, as winit takes both sizes for the same: the window would lose a row with
/// each start and on each way to a screen of another scale.
#[cfg(windows)]
fn show_sharply(window: *mut std::ffi::c_void) {
    use std::ffi::c_void;
    use std::ptr::null_mut;
    /// Left, top, right and bottom, as in RECT.
    type Rect = [i32; 4];
    type Procedure = unsafe extern "system" fn(*mut c_void, u32, usize, isize, usize, usize) -> isize;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowRect(window: *mut c_void, rect: *mut Rect) -> i32;
        fn ClientToScreen(window: *mut c_void, point: *mut [i32; 2]) -> i32;
        fn SetWindowPos(window: *mut c_void, after: *mut c_void, x: i32, y: i32, width: i32, height: i32, flags: u32) -> i32;
    }
    #[link(name = "comctl32")]
    unsafe extern "system" {
        fn SetWindowSubclass(window: *mut c_void, procedure: Procedure, id: usize, data: usize) -> i32;
        fn RemoveWindowSubclass(window: *mut c_void, procedure: Procedure, id: usize) -> i32;
        fn DefSubclassProc(window: *mut c_void, message: u32, wparam: usize, lparam: isize) -> isize;
    }
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmExtendFrameIntoClientArea(window: *mut c_void, margins: *const [i32; 4]) -> i32;
    }

    /// Lets Windows ask again where the contents of the window go.
    unsafe fn ask_again(window: *mut c_void) {
        const KEEP_SIZE_PLACE_ORDER_FOCUS: u32 = 0x0001 | 0x0002 | 0x0004 | 0x0010;
        const SWP_FRAMECHANGED: u32 = 0x0020;
        // SAFETY: the caller has a window of this thread.
        unsafe { SetWindowPos(window, null_mut(), 0, 0, 0, 0, KEEP_SIZE_PLACE_ORDER_FOCUS | SWP_FRAMECHANGED) };
    }

    /// Gets the messages of the window before winit does. `left_out` is how many rows the contents
    /// lack at the bottom: 1 while an edge is dragged, else 0.
    unsafe extern "system" fn put_back(window: *mut c_void, message: u32, wparam: usize, lparam: isize, id: usize, left_out: usize) -> isize {
        const WM_NCDESTROY: u32 = 0x0082;
        const WM_NCCALCSIZE: u32 = 0x0083;
        const WM_SIZING: u32 = 0x0214;
        const WM_EXITSIZEMOVE: u32 = 0x0232;
        // SAFETY: Windows calls this with a message for the window. With WM_NCCALCSIZE and a wparam
        // that is not zero comes a structure that begins with a RECT: the place of the window,
        // which the answer turns into that of its contents.
        unsafe {
            match message {
                WM_NCDESTROY => {
                    RemoveWindowSubclass(window, put_back, id);
                }
                // Comes before each new size, but not when the window is only moved. Setting the
                // procedure again changes nothing but `left_out`.
                WM_SIZING if left_out == 0 => {
                    SetWindowSubclass(window, put_back, id, 1);
                }
                WM_EXITSIZEMOVE if left_out != 0 => {
                    let answer = DefSubclassProc(window, message, wparam, lparam);
                    SetWindowSubclass(window, put_back, id, 0);
                    ask_again(window);
                    return answer;
                }
                _ => {}
            }
            if message != WM_NCCALCSIZE || wparam == 0 {
                return DefSubclassProc(window, message, wparam, lparam);
            }
            let place = lparam as *mut Rect;
            let [left, top, right, bottom] = *place;
            let answer = DefSubclassProc(window, message, wparam, lparam);
            if *place == [left, top + 1, right, bottom + 1] {
                *place = [left, top, right, bottom - left_out as i32];
            }
            answer
        }
    }

    let (mut whole, mut contents) = (Rect::default(), [0, 0]);
    // SAFETY: the window belongs to this thread, and what the pointers point to lives through the
    // calls. The margins are left, right, top and bottom.
    unsafe {
        let known = GetWindowRect(window, &mut whole) != 0 && ClientToScreen(window, &mut contents) != 0;
        if known && contents == [whole[0], whole[1] + 1] && SetWindowSubclass(window, put_back, 0, 0) != 0 {
            DwmExtendFrameIntoClientArea(window, &[0, 0, 0, 1]);
            ask_again(window);
        }
    }
}
