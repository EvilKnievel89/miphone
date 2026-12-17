//! Position and size of the main window, kept from one start to the next.
//!
//! eframe can do this as well, but not for this window: it would restore the size without the
//! zoom of the program, so the window would shrink with every start, and it would take the
//! place Windows gives a minimised window, far off every screen, for a real one.

use eframe::egui;
use egui_winit::winit::dpi::{PhysicalPosition, PhysicalSize};
use egui_winit::winit::window::Window;
use miphone::store::WindowPlace;

/// What must be left of the title bar on the screens, so that the window can be moved by it.
const GRIP: egui::Vec2 = egui::vec2(80.0, 16.0);
const TITLE_BAR: f32 = 32.0;

/// A screen in pixels, with the factor the system enlarges everything on it by.
#[derive(Clone, Copy)]
struct Screen {
    area: egui::Rect,
    scale: f32,
}

/// Where the window is now; `None` while it is minimised. A maximised window keeps the place
/// it had `before`, to go back to.
pub fn of(window: &Window, before: Option<WindowPlace>) -> Option<WindowPlace> {
    if window.is_minimized() == Some(true) {
        return None;
    }
    let maximized = window.is_maximized();
    if let (true, Some(before)) = (maximized, before) {
        return Some(WindowPlace { maximized, ..before });
    }
    let size = window.inner_size();
    if size.width == 0 || size.height == 0 {
        return None;
    }
    let logical = size.to_logical::<f64>(window.scale_factor());
    // Wayland tells no program where its windows are.
    let position = window.outer_position().ok().map(|at| (at.x, at.y));
    Some(WindowPlace { position, width: logical.width.round() as u32, height: logical.height.round() as u32, maximized })
}

/// Puts the window, which is not shown yet, where it was the last time.
pub fn restore(window: &Window, place: WindowPlace) {
    // The system holds only the user to the smallest size, and an older version allowed less.
    let [width, height] = crate::MIN_SIZE.map(|side| side.ceil() as u32);
    let place = WindowPlace { width: place.width.max(width), height: place.height.max(height), ..place };
    let main = window.primary_monitor();
    let others = window.available_monitors().filter(|screen| Some(screen) != main.as_ref());
    let screens: Vec<Screen> = main
        .clone()
        .into_iter()
        .chain(others)
        .map(|screen| {
            let (at, size) = (screen.position(), screen.size());
            let area = egui::Rect::from_min_size(egui::pos2(at.x as f32, at.y as f32), egui::vec2(size.width as f32, size.height as f32));
            Screen { area, scale: screen.scale_factor() as f32 }
        })
        .collect();
    let Some((position, size)) = fit(place, &screens) else { return };
    // The position first: a move to a screen with another scale changes the size.
    if let Some(at) = position {
        window.set_outer_position(PhysicalPosition::new(at.x.round() as i32, at.y.round() as i32));
    }
    let _ = window.request_inner_size(PhysicalSize::new(size.x.round() as u32, size.y.round() as u32));
    if place.maximized {
        egui_winit::set_maximized(window, true);
    }
}

/// Position and size in pixels for the place on these screens, of which the first is the main
/// one. The window is moved only if it could not be reached otherwise, e.g. because the screen
/// it was on is gone.
fn fit(place: WindowPlace, screens: &[Screen]) -> Option<(Option<egui::Pos2>, egui::Vec2)> {
    let points = egui::vec2(place.width as f32, place.height as f32);
    let on = |screen: &Screen| (points * screen.scale).min(screen.area.size());
    let main = screens.first()?;
    let Some((x, y)) = place.position else { return Some((None, on(main))) };
    let at = egui::pos2(x as f32, y as f32);
    let overlap = |a: egui::Rect, b: egui::Rect| a.intersect(b).size().max(egui::Vec2::ZERO);

    let shown = |screen: &Screen| {
        let part = overlap(egui::Rect::from_min_size(at, on(screen)), screen.area);
        part.x * part.y
    };
    let screen = screens.iter().fold(main, |best, screen| if shown(screen) > shown(best) { screen } else { best });
    let size = on(screen);
    let title_bar = egui::Rect::from_min_size(at, egui::vec2(size.x, TITLE_BAR * screen.scale));
    let within_reach = screens.iter().any(|other| {
        let part = overlap(title_bar, other.area);
        part.x >= GRIP.x * screen.scale && part.y >= GRIP.y * screen.scale
    });
    let at = if within_reach { at } else { at.clamp(screen.area.min, screen.area.max - size) };
    Some((Some(at), size))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(x: f32, y: f32, width: f32, height: f32, scale: f32) -> Screen {
        Screen { area: egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, height)), scale }
    }

    fn at(x: i32, y: i32) -> WindowPlace {
        WindowPlace { position: Some((x, y)), width: 440, height: 726, maximized: false }
    }

    #[test]
    fn stays_where_it_was() {
        let screens = [screen(0.0, 0.0, 1920.0, 1080.0, 1.0), screen(-2560.0, 0.0, 2560.0, 1440.0, 1.5)];
        assert_eq!(fit(at(100, 50), &screens), Some((Some(egui::pos2(100.0, 50.0)), egui::vec2(440.0, 726.0))));
        // On the other screen everything is larger.
        assert_eq!(fit(at(-2000, 50), &screens), Some((Some(egui::pos2(-2000.0, 50.0)), egui::vec2(660.0, 1089.0))));
        // Partly outside, but with enough of the title bar left to move it.
        assert_eq!(fit(at(1800, 900), &screens).unwrap().0, Some(egui::pos2(1800.0, 900.0)));
        // Where the position is not known only the size counts.
        assert_eq!(fit(WindowPlace { position: None, ..at(0, 0) }, &screens), Some((None, egui::vec2(440.0, 726.0))));
        assert_eq!(fit(at(0, 0), &[]), None);
    }

    #[test]
    fn comes_back_within_reach() {
        let screens = [screen(0.0, 0.0, 1920.0, 1080.0, 1.0)];
        let place = |x, y| fit(at(x, y), &screens).unwrap().0.unwrap();
        assert_eq!(place(-2000, 50), egui::pos2(0.0, 50.0), "its screen is gone");
        assert_eq!(place(1900, 200), egui::pos2(1480.0, 200.0), "next to nothing left at the edge");
        assert_eq!(place(300, -60), egui::pos2(300.0, 0.0), "title bar above the screen");
        assert_eq!(place(300, 1075), egui::pos2(300.0, 354.0));
        // Larger than the screen is now.
        assert_eq!(fit(at(5000, 0), &[screen(0.0, 0.0, 800.0, 600.0, 1.0)]), Some((Some(egui::pos2(360.0, 0.0)), egui::vec2(440.0, 600.0))));
    }
}
