//! The mark that shows a status: a dot in its colour or, for those who cannot tell the colours
//! apart, a sign that differs for each status.

use std::time::Duration;

use eframe::egui::{self, Color32};
use egui_material_icons::icons::{ICON_CALL, ICON_CHECK, ICON_CLOSE, ICON_EDIT, ICON_NOTIFICATIONS, ICON_PAUSE, ICON_QUESTION_MARK};
use egui_material_icons::MaterialIcon;
use miphone::tr;
use miphone::wsp::Indicator;

use crate::theme::{self, Palette};

/// What a mark stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mark {
    Available,
    Away,
    /// An agent takes a break.
    Pause,
    Busy,
    Ringing,
    /// An agent finishes the work after a call.
    WrapUp,
    DoNotDisturb,
    Offline,
    Unknown,
}

/// Half the room a sign takes.
pub const RADIUS: f32 = 7.5;

impl Mark {
    pub const ALL: [Mark; 9] = [Mark::Available, Mark::Away, Mark::Busy, Mark::Ringing, Mark::DoNotDisturb, Mark::Offline, Mark::Unknown, Mark::Pause, Mark::WrapUp];

    pub fn of(indicator: Indicator) -> Mark {
        match indicator {
            Indicator::Available => Mark::Available,
            Indicator::Away => Mark::Away,
            Indicator::Busy => Mark::Busy,
            Indicator::Ringing => Mark::Ringing,
            Indicator::DoNotDisturb => Mark::DoNotDisturb,
            Indicator::Offline => Mark::Offline,
            Indicator::Unknown => Mark::Unknown,
        }
    }

    pub fn colour(self, palette: &Palette) -> Color32 {
        match self {
            Mark::Available => palette.available,
            Mark::Away | Mark::Pause => palette.away,
            Mark::Busy | Mark::Ringing | Mark::WrapUp => palette.busy,
            Mark::DoNotDisturb => palette.do_not_disturb,
            Mark::Offline | Mark::Unknown => palette.offline,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mark::Available => tr!("Verfügbar", "Available"),
            Mark::Away => tr!("Abwesend", "Away"),
            Mark::Pause => "Pause",
            Mark::Busy => tr!("Beschäftigt", "Busy"),
            Mark::Ringing => tr!("Klingelt", "Ringing"),
            Mark::WrapUp => tr!("Nachbearbeitung", "Wrap-up"),
            Mark::DoNotDisturb => tr!("Nicht stören", "Do not disturb"),
            Mark::Offline => "Offline",
            Mark::Unknown => tr!("Unbekannt", "Unknown"),
        }
    }

    /// The colour of the sign. Its lines are thin, so it has to stand out more from the
    /// background than a dot.
    fn ink(self, dark: bool) -> Color32 {
        let (on_dark, on_light) = match self {
            Mark::Available => (0x56d3c9, 0x0b7364),
            Mark::Away | Mark::Pause => (0xe6aa1e, 0x8f5c00),
            Mark::Busy | Mark::Ringing | Mark::WrapUp => (0xf26b65, 0xc02c27),
            Mark::DoNotDisturb => (0xe8739b, 0x961e3c),
            Mark::Offline | Mark::Unknown => (0x9aa4b3, 0x5f6872),
        };
        theme::rgb(if dark { on_dark } else { on_light })
    }

    /// `None` for the two that are drawn as a ring: their icons are filled, which leaves little
    /// to see of what is in them.
    fn sign(self) -> Option<MaterialIcon> {
        Some(match self {
            Mark::Available => ICON_CHECK,
            Mark::Away | Mark::DoNotDisturb => return None,
            Mark::Pause => ICON_PAUSE,
            Mark::Busy => ICON_CALL,
            Mark::Ringing => ICON_NOTIFICATIONS,
            Mark::WrapUp => ICON_EDIT,
            Mark::Offline => ICON_CLOSE,
            Mark::Unknown => ICON_QUESTION_MARK,
        })
    }

    /// Draws the mark as a plain dot, blinking while it rings.
    pub fn dot(self, ui: &egui::Ui, centre: egui::Pos2, radius: f32) {
        ui.painter().circle_filled(centre, radius, self.blinking(ui, self.colour(Palette::of(ui))));
    }

    /// Draws the mark as its sign.
    pub fn draw_sign(self, ui: &egui::Ui, centre: egui::Pos2) {
        let colour = self.blinking(ui, self.ink(ui.visuals().dark_mode));
        if let Some(icon) = self.sign() {
            // The tick fills less of its square than the others.
            let size = if self == Mark::Available { 19.0 } else { 16.0 };
            // Twice, a little apart: the icons come in one weight only, which is thin at this size.
            for shift in [-0.25, 0.25] {
                theme::icon_at(ui, centre + egui::vec2(shift, 0.0), icon, size, colour);
            }
            return;
        }
        let stroke = egui::Stroke::new(1.8, colour);
        let radius = RADIUS - 1.2;
        ui.painter().circle_stroke(centre, radius, stroke);
        if self == Mark::Away {
            let hands = vec![centre - egui::vec2(0.0, 0.62 * radius), centre, centre + egui::vec2(0.5 * radius, 0.0)];
            ui.painter().add(egui::Shape::line(hands, stroke));
        } else {
            let end = egui::Vec2::splat(radius * std::f32::consts::FRAC_1_SQRT_2);
            ui.painter().line_segment([centre - end, centre + end], stroke);
        }
    }

    /// The colour right now: a mark that blinks is pale half of the time.
    fn blinking(self, ui: &egui::Ui, colour: Color32) -> Color32 {
        if self != Mark::Ringing {
            return colour;
        }
        ui.ctx().request_repaint_after(Duration::from_millis(250));
        if ui.input(|i| i.time).fract() < 0.5 { colour } else { colour.gamma_multiply(0.25) }
    }
}

/// All marks with their names, for the settings.
pub fn legend(ui: &mut egui::Ui) {
    let palette = Palette::of(ui);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(12.0, 6.0);
        for mark in Mark::ALL {
            let text = egui::WidgetText::from(egui::RichText::new(mark.label()).small()).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body);
            let left = 2.0 * RADIUS + 5.0;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(left + text.size().x, 2.0 * RADIUS + 1.0), egui::Sense::hover());
            mark.draw_sign(ui, egui::pos2(rect.left() + RADIUS, rect.center().y));
            ui.painter().galley(egui::pos2(rect.left() + left, rect.center().y - text.size().y / 2.0), text, palette.soft);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_status_has_a_sign_of_its_own() {
        let signs: std::collections::HashSet<_> = Mark::ALL.iter().filter_map(|mark| mark.sign()).map(|icon| icon.codepoint).collect();
        let drawn = Mark::ALL.iter().filter(|mark| mark.sign().is_none()).count();
        assert_eq!((signs.len(), drawn), (Mark::ALL.len() - 2, 2));
        let labels: std::collections::HashSet<_> = Mark::ALL.iter().map(|mark| mark.label()).collect();
        assert_eq!(labels.len(), Mark::ALL.len());
    }

    #[test]
    fn signs_stand_out_from_the_background() {
        let luminance = |colour: Color32| {
            let [r, g, b, _] = egui::Rgba::from(colour).to_array();
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        let ctx = egui::Context::default();
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            ctx.set_theme(theme);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let palette = Palette::of(ui);
                for (mark, ground) in Mark::ALL.into_iter().flat_map(|mark| [palette.page, palette.chrome].map(|ground| (mark, ground))) {
                    let (a, b) = (luminance(mark.ink(theme == egui::Theme::Dark)), luminance(ground));
                    assert!(a.max(b) / a.min(b) >= 4.5, "{mark:?} in {theme:?}: {}", a.max(b) / a.min(b));
                }
            });
            output.textures_delta.clear();
        }
    }
}
