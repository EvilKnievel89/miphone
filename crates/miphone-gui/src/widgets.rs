//! What the user can put into the free areas of the phone page. So far there is one such
//! area, below the dial pad. Nothing on the page tells that it is there; a double click with
//! the right mouse button on it opens the choice.

use eframe::egui;
use miphone::tr;

/// What an area shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Widget {
    #[default]
    Empty,
    /// The latest calls.
    History,
    /// A cat, see `cat`.
    Cat,
    /// A dog, see `dog`.
    Dog,
}

impl Widget {
    pub const ALL: [Widget; 4] = [Widget::Empty, Widget::History, Widget::Cat, Widget::Dog];

    pub fn label(self) -> &'static str {
        match self {
            Widget::Empty => tr!("Leer", "Empty"),
            Widget::History => tr!("Verlauf", "History"),
            Widget::Cat => tr!("Katze", "Cat"),
            Widget::Dog => tr!("Hund", "Dog"),
        }
    }

    /// How the choice is stored.
    pub fn to_setting(self) -> &'static str {
        match self {
            Widget::Empty => "empty",
            Widget::History => "history",
            Widget::Cat => "cat",
            Widget::Dog => "dog",
        }
    }

    /// Anything unknown, as from a newer version, is an empty area.
    pub fn from_setting(setting: &str) -> Widget {
        Widget::ALL.into_iter().find(|widget| widget.to_setting() == setting).unwrap_or_default()
    }
}

/// Makes the area take clicks. It is not to be reached with the Tab key: the focus would be on
/// something nobody sees.
pub fn sense(ui: &egui::Ui, area: egui::Rect, id: &str) -> egui::Response {
    ui.interact(area, ui.scope_id().with(id), egui::Sense::CLICK)
}

/// Opens the choice of the area's widget. Returns what the user chose, if anything.
pub fn choice(response: &egui::Response, current: Widget) -> Option<Widget> {
    let open = response.double_clicked_by(egui::PointerButton::Secondary).then_some(egui::SetOpenCommand::Bool(true));
    let mut chosen = None;
    egui::Popup::menu(response).open_memory(open).at_pointer_fixed().show(|ui| {
        for widget in Widget::ALL {
            if ui.add(egui::Button::selectable(widget == current, widget.label())).clicked() {
                chosen = Some(widget);
                ui.close();
            }
        }
    });
    chosen
}

/// This much of an area stays clear before it begins to fade out.
const CLEAR: f32 = 0.7;

/// Lets what is drawn in the lower part of the area fade into the background, with a soft
/// beginning and end.
pub fn fade_out(ui: &egui::Ui, area: egui::Rect, background: egui::Color32) {
    const STEPS: u32 = 12;
    let mut mesh = egui::Mesh::default();
    for step in 0..=STEPS {
        let way = step as f32 / STEPS as f32;
        let y = egui::lerp(area.y_range(), egui::lerp(CLEAR..=1.0, way));
        let colour = background.gamma_multiply(way * way * (3.0 - 2.0 * way));
        mesh.colored_vertex(egui::pos2(area.left(), y), colour);
        mesh.colored_vertex(egui::pos2(area.right(), y), colour);
        if step > 0 {
            let first = 2 * (step - 1);
            mesh.add_triangle(first, first + 1, first + 2);
            mesh.add_triangle(first + 1, first + 2, first + 3);
        }
    }
    ui.painter().add(mesh);
}

#[cfg(test)]
mod tests {
    use super::Widget;

    #[test]
    fn settings_roundtrip() {
        for widget in Widget::ALL {
            assert_eq!(Widget::from_setting(widget.to_setting()), widget);
        }
        assert_eq!(Widget::from_setting(""), Widget::Empty);
        assert_eq!(Widget::from_setting("weather"), Widget::Empty);
    }
}
