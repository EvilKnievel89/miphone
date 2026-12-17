//! The two bars that show during a call how loud each side is.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use egui_material_icons::icons::{ICON_MIC, ICON_MIC_OFF, ICON_VOLUME_UP};
use egui_material_icons::MaterialIcon;
use miphone::media::Levels;
use miphone::tr;

use crate::theme::{self, Palette};

/// Height of a row: the icon with the bar beside it.
const ROW: f32 = 16.0;
const BAR: f32 = 6.0;
/// The bar rises at once and takes about a second to fall from one end to the other, so
/// that it can be read.
const FALL: f32 = 1.2;
/// How often the bars are drawn.
pub const FRAME: Duration = Duration::from_millis(33);
/// The same without a graphics card. There every picture of the window, however little
/// changes in it, keeps all cores busy for some 60 ms, which a call should not suffer from.
pub const SOFTWARE_FRAME: Duration = Duration::from_millis(200);
/// After a longer break, in seconds, what piled up meanwhile is no longer news.
const STALE: f64 = 0.5;

/// What the bars show now.
#[derive(Default)]
pub struct Bars {
    peer: f32,
    own: f32,
    /// When they were drawn last.
    at: f64,
}

impl Bars {
    pub fn show(&mut self, ui: &mut egui::Ui, levels: Option<&Levels>, muted: bool, width: f32) {
        let now = ui.input(|i| i.time);
        let passed = now - self.at;
        self.at = now;
        let ((peer, peer_loudest), (own, own_loudest)) =
            levels.map(|l| ((l.peer.take(), l.peer.loudest()), (l.own.take(), l.own.loudest()))).unwrap_or_default();
        if passed > STALE {
            (self.peer, self.own) = (0.0, 0.0);
        } else {
            self.peer = follow(self.peer, peer, passed as f32);
            self.own = follow(self.own, own, passed as f32);
        }
        let palette = Palette::of(ui);
        row(ui, width, ICON_VOLUME_UP, palette.soft, self.peer, peer_loudest, tr!("Lautstärke des Gesprächspartners, wie du sie hörst", "Volume of the other side as you hear it"));
        ui.add_space(3.0);
        let (icon, colour) = if muted { (ICON_MIC_OFF, palette.danger) } else { (ICON_MIC, palette.soft) };
        row(ui, width, icon, colour, self.own, own_loudest, tr!("Lautstärke deines Mikrofons", "Volume of your microphone"));
    }
}

/// Where a bar stands after `passed` seconds, with a new level.
fn follow(shown: f32, level: f32, passed: f32) -> f32 {
    (shown - FALL * passed).max(level).max(0.0)
}

/// One bar with its icon, and a line at the loudest moment of the call.
fn row(ui: &mut egui::Ui, width: f32, icon: MaterialIcon, icon_colour: egui::Color32, level: f32, loudest: f32, name: &str) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, ROW), egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Meter, true, name));
    let palette = Palette::of(ui);
    theme::icon_at(ui, egui::pos2(rect.left() + ROW / 2.0, rect.center().y), icon, 15.0, icon_colour);
    let left = rect.left() + ROW + 8.0;
    let rail = egui::Rect::from_min_max(egui::pos2(left, rect.center().y - BAR / 2.0), egui::pos2(rect.right(), rect.center().y + BAR / 2.0));
    let round = BAR / 2.0;
    ui.painter().rect_filled(rail, round, palette.control);
    if level > 0.0 {
        // Cut off rather than made narrower, so that the round end on the left stays.
        let filled = egui::Rect::from_min_max(rail.min, egui::pos2(rail.left() + rail.width() * level, rail.bottom()));
        ui.painter().with_clip_rect(filled.intersect(ui.clip_rect())).rect_filled(rail, round, palette.accent);
    }
    if loudest > 0.0 {
        let x = (rail.left() + rail.width() * loudest).clamp(rail.left() + 1.0, rail.right() - 1.0);
        let mark = egui::Rect::from_center_size(egui::pos2(x, rail.center().y), egui::vec2(2.0, BAR + 6.0));
        ui.painter().rect_filled(mark, 1.0, palette.amber);
    }
    response.on_hover_text(format!("{name}\n{}", tr!("Der Strich zeigt den lautesten Moment des Anrufs.", "The line marks the loudest moment of the call.")));
}

/// Two people talking in turns, for the demo. Goes on until the levels are dropped.
pub fn sample() -> Arc<Levels> {
    let levels = Arc::new(Levels::default());
    let heard = Arc::downgrade(&levels);
    std::thread::spawn(move || {
        let start = Instant::now();
        while let Some(levels) = heard.upgrade() {
            let t = start.elapsed().as_secs_f32();
            let voice = |t: f32| 6000.0 * (t * 9.0).sin().abs() * (0.6 + 0.4 * (t * 2.3).sin());
            let (talking, listening) = if t % 6.0 < 3.5 { (&levels.peer, &levels.own) } else { (&levels.own, &levels.peer) };
            talking.feed(&[voice(t) as i16]);
            listening.feed(&[60]);
            drop(levels);
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    levels
}

#[cfg(test)]
mod tests {
    use super::follow;

    #[test]
    fn bars_rise_at_once_and_fall_slowly() {
        assert_eq!(follow(0.2, 0.8, 0.03), 0.8);
        assert!((follow(0.8, 0.0, 0.1) - 0.68).abs() < 0.001);
        assert_eq!(follow(0.1, 0.0, 0.4), 0.0);
        assert_eq!(follow(0.5, 0.49, 0.1), 0.49);
    }
}
