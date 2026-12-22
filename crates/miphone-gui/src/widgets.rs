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
}

impl Widget {
    pub const ALL: [Widget; 2] = [Widget::Empty, Widget::History];

    pub fn label(self) -> &'static str {
        match self {
            Widget::Empty => tr!("Leer", "Empty"),
            Widget::History => tr!("Verlauf", "History"),
        }
    }

    /// How the choice is stored.
    pub fn to_setting(self) -> &'static str {
        match self {
            Widget::Empty => "empty",
            Widget::History => "history",
        }
    }

    /// Anything unknown, as from a newer version, is an empty area.
    pub fn from_setting(setting: &str) -> Widget {
        Widget::ALL.into_iter().find(|widget| widget.to_setting() == setting).unwrap_or_default()
    }
}

/// Makes the area open the choice of its widget. Returns what the user chose, if anything.
pub fn choice(ui: &egui::Ui, area: egui::Rect, id: &str, current: Widget) -> Option<Widget> {
    // Not to be reached with the Tab key: the focus would be on something nobody sees.
    let response = ui.interact(area, ui.scope_id().with(id), egui::Sense::CLICK);
    let open = response.double_clicked_by(egui::PointerButton::Secondary).then_some(egui::SetOpenCommand::Bool(true));
    let mut chosen = None;
    egui::Popup::menu(&response).open_memory(open).at_pointer_fixed().show(|ui| {
        for widget in Widget::ALL {
            if ui.add(egui::Button::selectable(widget == current, widget.label())).clicked() {
                chosen = Some(widget);
                ui.close();
            }
        }
    });
    chosen
}

/// Lets what is drawn in the area fade into the background towards its lower edge.
pub fn fade_out(ui: &egui::Ui, area: egui::Rect, background: egui::Color32) {
    let mut mesh = egui::Mesh::default();
    for (y, colour) in [(area.top(), egui::Color32::TRANSPARENT), (area.bottom(), background)] {
        mesh.colored_vertex(egui::pos2(area.left(), y), colour);
        mesh.colored_vertex(egui::pos2(area.right(), y), colour);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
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
