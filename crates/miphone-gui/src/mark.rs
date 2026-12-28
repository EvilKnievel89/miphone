//! The mark that shows a status: a dot in its colour or, for those who cannot tell the colours
//! apart, a larger one with a sign that differs for each status.

use std::time::Duration;

use eframe::egui::{self, Color32};
use egui_material_icons::icons::{ICON_CALL, ICON_CHECK, ICON_CLOSE, ICON_EDIT, ICON_NOTIFICATIONS, ICON_PAUSE, ICON_QUESTION_MARK, ICON_REMOVE};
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

/// Radius of a mark with a sign.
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

    /// `None` for the hands of a clock, which are drawn: the icon has a circle of its own.
    fn sign(self) -> Option<MaterialIcon> {
        Some(match self {
            Mark::Available => ICON_CHECK,
            Mark::Away => return None,
            Mark::Pause => ICON_PAUSE,
            Mark::Busy => ICON_CALL,
            Mark::Ringing => ICON_NOTIFICATIONS,
            Mark::WrapUp => ICON_EDIT,
            Mark::DoNotDisturb => ICON_REMOVE,
            Mark::Offline => ICON_CLOSE,
            Mark::Unknown => ICON_QUESTION_MARK,
        })
    }

    /// Draws the mark as a plain dot, blinking while it rings.
    pub fn dot(self, ui: &egui::Ui, centre: egui::Pos2, radius: f32) {
        ui.painter().circle_filled(centre, radius, self.blinking(ui, self.colour(Palette::of(ui))));
    }

    /// Draws the mark with its sign.
    pub fn with_sign(self, ui: &egui::Ui, centre: egui::Pos2, radius: f32) {
        let colour = self.colour(Palette::of(ui));
        ui.painter().circle_filled(centre, radius, self.blinking(ui, colour));
        let ink = ink_on(colour);
        match self.sign() {
            Some(icon) => theme::icon_at(ui, centre, icon, radius * 1.6, ink),
            None => {
                // Shifted a little, so that the angle of the hands sits in the middle.
                let middle = centre + egui::vec2(-0.12, 0.12) * radius;
                let hands = vec![middle - egui::vec2(0.0, 0.62 * radius), middle, middle + egui::vec2(0.52 * radius, 0.0)];
                ui.painter().add(egui::Shape::line(hands, egui::Stroke::new(radius * 0.22, ink)));
            }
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

/// Black or white, whichever stands out more from this colour.
fn ink_on(colour: Color32) -> Color32 {
    // Contrast with white and with black is the same at this luminance (WCAG).
    if luminance(colour) > 0.179 { Color32::BLACK } else { Color32::WHITE }
}

fn luminance(colour: Color32) -> f32 {
    let [r, g, b, _] = egui::Rgba::from(colour).to_array();
    0.2126 * r + 0.7152 * g + 0.0722 * b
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
            mark.with_sign(ui, egui::pos2(rect.left() + RADIUS, rect.center().y), RADIUS);
            ui.painter().galley(egui::pos2(rect.left() + left, rect.center().y - text.size().y / 2.0), text, palette.soft);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_status_has_a_sign_of_its_own() {
        let signs: std::collections::HashSet<_> = Mark::ALL.iter().map(|mark| mark.sign().map(|icon| icon.codepoint)).collect();
        assert_eq!(signs.len(), Mark::ALL.len());
        let labels: std::collections::HashSet<_> = Mark::ALL.iter().map(|mark| mark.label()).collect();
        assert_eq!(labels.len(), Mark::ALL.len());
    }

    #[test]
    fn signs_stand_out_from_their_colour() {
        let ctx = egui::Context::default();
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            ctx.set_theme(theme);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                for mark in Mark::ALL {
                    let colour = mark.colour(Palette::of(ui));
                    let (a, b) = (luminance(colour) + 0.05, luminance(ink_on(colour)) + 0.05);
                    assert!(a.max(b) / a.min(b) >= 4.5, "{mark:?} in {theme:?}");
                }
            });
            output.textures_delta.clear();
        }
    }
}
