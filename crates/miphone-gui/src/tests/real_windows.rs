//! What needs real windows.

use eframe::egui;

use crate::tests::PhonePage;
use crate::window::{finish_windows, window_edges};
use crate::{popup, theme};

/// winit makes only one event loop in a program, so all that needs real windows is in this test.
#[test]
fn the_contents_of_a_window_stay_in_their_place() {
    use egui_winit::winit::dpi::PhysicalSize;
    use egui_winit::winit::event_loop::EventLoop;
    use egui_winit::winit::platform::windows::EventLoopBuilderExtWindows;
    use egui_winit::winit::window::Window;
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let events = EventLoop::builder().with_any_thread(true).build().unwrap();
    // Made as eframe makes them, but never shown.
    let window = |decorations| {
        let look = egui::ViewportBuilder::default().with_decorations(decorations).with_visible(false);
        #[expect(deprecated, reason = "the other way needs a program that runs")]
        events.create_window(egui_winit::create_winit_window_attributes(&ctx, look)).unwrap()
    };
    // How far the contents begin below and right of the window itself.
    let offset = |window: &Window| {
        let (contents, whole) = (window.inner_position().unwrap(), window.outer_position().unwrap());
        (contents.x - whole.x, contents.y - whole.y)
    };
    // What Windows sends while the user drags an edge.
    let send = |window: &Window, message: u32| {
        use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SendMessageW(window: *mut std::ffi::c_void, message: u32, wparam: usize, lparam: isize) -> isize;
        }
        let RawWindowHandle::Win32(handle) = window.window_handle().unwrap().as_raw() else { unreachable!() };
        let mut place = [0_i32; 4];
        // SAFETY: the window exists, and the RECT that comes with WM_SIZING lives through the call.
        unsafe { SendMessageW(handle.hwnd.get() as *mut std::ffi::c_void, message, 0, (&raw mut place) as isize) };
    };
    let (own, framed) = (window(false), window(true));
    let frame = offset(&framed);
    assert_eq!(offset(&own), (0, 1), "no longer moved: does `show_sharply` still have to bring the shadow?");
    let (place, size) = (own.outer_position().unwrap(), own.outer_size());
    for _ in 0..2 {
        finish_windows();
        assert_eq!((offset(&own), own.outer_position().unwrap(), own.outer_size(), own.inner_size()), ((0, 0), place, size, size));
    }
    // Windows asks for the place again with every new size.
    let size = PhysicalSize::new(500, 300);
    let _ = own.request_inner_size(size);
    assert_eq!((offset(&own), own.inner_size(), own.outer_size()), ((0, 0), size, size));
    // While an edge is dragged the last row is left out, and only then: the size that is kept
    // for the next start is that of the contents.
    const WM_SIZING: u32 = 0x0214;
    const WM_EXITSIZEMOVE: u32 = 0x0232;
    for size in [PhysicalSize::new(500, 340), PhysicalSize::new(460, 340)] {
        send(&own, WM_EXITSIZEMOVE); // the end of a move
        assert_eq!(own.inner_size(), own.outer_size());
        send(&own, WM_SIZING);
        let _ = own.request_inner_size(size);
        let less = PhysicalSize::new(size.width, size.height - 1);
        assert_eq!((offset(&own), own.inner_size(), own.outer_size()), ((0, 0), less, size));
        finish_windows(); // as with every picture
        assert_eq!(own.inner_size(), less);
        send(&own, WM_EXITSIZEMOVE);
        assert_eq!((offset(&own), own.inner_size(), own.outer_size()), ((0, 0), size, size));
    }
    // Only winit's own move is taken back, no other answer.
    assert!(frame.1 > 1 && offset(&framed) == frame, "one with a frame is left alone");
    own.set_decorations(true);
    assert_eq!(offset(&own), frame);
    // Every window of the program gets this by being drawn.
    let (frame, slide, clicked) = (eframe::Frame::_new_kittest(), popup::Slide::new(popup::Corner::TopLeft), popup::Clicked::default());
    for popup in [false, true] {
        let own = window(false);
        let draw = |ui: &mut egui::Ui| match popup {
            true => popup::show(ui.ctx(), &frame, &slide, popup::Content { peer: "1001".into(), queue: None, photo: None, talk: None }, &clicked),
            false => window_edges(ui.ctx()),
        };
        ctx.run_ui(egui::RawInput::default(), draw).textures_delta.clear();
        assert_eq!(offset(&own), (0, 0), "popup: {popup}");
    }
}

/// Only its second picture brings a dialog onto the screen, so that one must not fail to come.
#[test]
fn a_dialog_is_shown_by_its_second_picture() {
    // In place of eframe: draws the window and notes which one it was and whether it is shown.
    let drawn = std::rc::Rc::new(std::cell::Cell::new(None));
    let note = drawn.clone();
    egui::Context::set_immediate_viewport_renderer(move |ctx, mut window| {
        let id = window.ids.this;
        note.set(Some((id, window.builder.visible)));
        let input = egui::RawInput { viewport_id: id, viewports: std::iter::once((id, Default::default())).collect(), ..Default::default() };
        ctx.run_ui(input, |ui| (window.viewport_ui_cb)(ui)).textures_delta.clear();
    });
    for dialog in ["books", "managestatus", "mynumbers"] {
        let PhonePage { mut app, ctx, .. } = PhonePage::new(dialog);
        ctx.set_embed_viewports(false);
        let mut input = egui::RawInput::default();
        for shown in [false, true, true] {
            let mut output = ctx.run_ui(input.clone(), |ui| {
                app.books_window(ui.ctx());
                app.statuses_window(ui.ctx());
                app.own_numbers_window(ui.ctx());
            });
            output.textures_delta.clear();
            let (id, visible) = drawn.take().expect("a window");
            assert_eq!(visible, Some(shown), "{dialog}");
            assert!(shown || output.viewport_output[&egui::ViewportId::ROOT].repaint_delay.is_zero(), "{dialog}: the next picture is asked for");
            input.viewports.insert(id, Default::default());
        }
    }
}
