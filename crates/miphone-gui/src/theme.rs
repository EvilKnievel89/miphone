//! The look of the window: colours for the light and the dark mode, fonts, and the few
//! widgets egui has no counterpart for.

use std::sync::Arc;

use eframe::egui::{self, Color32, FontFamily, FontId, Stroke};
use egui_material_icons::MaterialIcon;

/// The colours of one mode.
pub struct Palette {
    /// Title bar, sidebar and header.
    pub chrome: Color32,
    /// Behind the pages.
    pub page: Color32,
    /// Keys, buttons and cards.
    pub surface: Color32,
    /// The same under the pointer and while pressed.
    pub surface_hovered: Color32,
    pub surface_pressed: Color32,
    /// Text fields.
    pub field: Color32,
    /// Menus and windows above the page.
    pub raised: Color32,
    pub border: Color32,
    /// Boxes of checkboxes and rails of sliders, which have to stand out from the page.
    pub control: Color32,
    /// Names and digits, running text, icons, and small labels.
    pub strong: Color32,
    pub text: Color32,
    pub soft: Color32,
    pub muted: Color32,
    /// What is selected or can be followed, and the tint behind it.
    pub accent: Color32,
    pub accent_tint: Color32,
    /// The number being dialled, and badges with the text on them.
    pub amber: Color32,
    pub on_amber: Color32,
    /// Errors and missed calls, as text.
    pub danger: Color32,
    pub available: Color32,
    pub away: Color32,
    pub busy: Color32,
    pub do_not_disturb: Color32,
    pub offline: Color32,
    /// Opacity of the shadow under menus and windows.
    shadow: u8,
}

/// The call button.
pub const CALL: Color32 = Color32::from_rgb(16, 185, 129);
/// Buttons with white text on them: green, dark enough to read it, and red.
pub const CONFIRM: Color32 = Color32::from_rgb(10, 125, 90);
pub const REJECT: Color32 = Color32::from_rgb(205, 58, 58);

pub const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const DARK: Palette = Palette {
    chrome: rgb(0x060c15),
    page: rgb(0x0a131e),
    surface: rgb(0x0d1b2a),
    surface_hovered: rgb(0x13273b),
    surface_pressed: rgb(0x1b354e),
    field: rgb(0x080f18),
    raised: rgb(0x0f1e2e),
    border: rgb(0x1e2f42),
    control: rgb(0x2a4159),
    strong: rgb(0xe2e8f3),
    text: rgb(0xc2ccdb),
    soft: rgb(0x939cab),
    muted: rgb(0x74849d),
    accent: rgb(0x56d3c9),
    accent_tint: rgb(0x103a40),
    amber: rgb(0xe6aa5c),
    on_amber: rgb(0x0a0d12),
    danger: rgb(0xf2766d),
    available: rgb(0x56d3c9),
    away: rgb(0xe6aa1e),
    busy: rgb(0xe0524c),
    do_not_disturb: rgb(0xb03058),
    offline: rgb(0x7d8796),
    shadow: 120,
};

const LIGHT: Palette = Palette {
    chrome: rgb(0xe7edf3),
    page: rgb(0xf1f6fa),
    surface: rgb(0xffffff),
    surface_hovered: rgb(0xe9f2f4),
    surface_pressed: rgb(0xd3e5e6),
    field: rgb(0xffffff),
    raised: rgb(0xf4f8fc),
    border: rgb(0xcbd5df),
    control: rgb(0xc0ccd8),
    strong: rgb(0x132638),
    text: rgb(0x2c3d4e),
    soft: rgb(0x5b6976),
    muted: rgb(0x5f6c7a),
    accent: rgb(0x0f6c63),
    accent_tint: rgb(0xcde8e4),
    amber: rgb(0x7d5104),
    on_amber: rgb(0xfffad6),
    danger: rgb(0xb93030),
    available: rgb(0x14a38e),
    away: rgb(0xe0a010),
    busy: rgb(0xd23c37),
    do_not_disturb: rgb(0x961e3c),
    offline: rgb(0x8c8c8c),
    shadow: 60,
};

impl Palette {
    pub fn of(ui: &egui::Ui) -> &'static Palette {
        if ui.visuals().dark_mode { &DARK } else { &LIGHT }
    }

    /// The colours as egui's own widgets use them.
    fn visuals(&self, base: egui::Visuals) -> egui::Visuals {
        let mut v = base;
        let widget = |fill, weak_fill, stroke, text| egui::style::WidgetVisuals {
            bg_fill: fill,
            weak_bg_fill: weak_fill,
            bg_stroke: Stroke::new(1.0, stroke),
            corner_radius: RADIUS.into(),
            fg_stroke: Stroke::new(1.0, text),
            expansion: 0.0,
        };
        v.widgets.noninteractive = widget(self.page, self.page, self.border, self.text);
        v.widgets.inactive = widget(self.control, self.surface, self.border, self.text);
        v.widgets.hovered = widget(self.surface_pressed, self.surface_hovered, self.accent.gamma_multiply(0.6), self.strong);
        v.widgets.active = widget(self.surface_pressed, self.surface_pressed, self.accent, self.strong);
        v.widgets.open = widget(self.control, self.surface_hovered, self.accent, self.strong);
        v.weak_text_color = Some(self.muted);
        v.selection.bg_fill = self.accent_tint;
        v.selection.stroke = Stroke::new(1.0, self.accent);
        v.text_cursor.stroke.color = self.accent;
        v.hyperlink_color = self.accent;
        v.faint_bg_color = self.surface;
        v.extreme_bg_color = self.field;
        v.code_bg_color = self.surface;
        v.warn_fg_color = self.amber;
        v.error_fg_color = self.danger;
        v.panel_fill = self.page;
        v.window_fill = self.raised;
        v.window_stroke = Stroke::new(1.0, self.border);
        v.window_corner_radius = 6.into();
        v.menu_corner_radius = RADIUS.into();
        v.window_shadow = self.shadow();
        v.popup_shadow = self.shadow();
        v
    }

    /// The shadow under what lies above the page.
    pub fn shadow(&self) -> egui::Shadow {
        egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(self.shadow) }
    }
}

/// How round the corners of keys, buttons and fields are.
pub const RADIUS: u8 = 3;

/// Inter for text, JetBrains Mono for numbers (both SIL Open Font License, see
/// `assets/fonts`), built into the executable.
const TEXT_FONT: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
const BOLD_FONT: &[u8] = include_bytes!("../assets/fonts/Inter-SemiBold.ttf");
const DIGIT_FONT: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf");

/// The family of headings and names.
fn bold_family() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// Sets fonts, sizes and the colours of both modes.
pub fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    // egui's own fonts stay as fallback for characters these lack.
    let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    fonts.families.insert(bold_family(), fallback);
    for (name, data, family) in [("Inter", TEXT_FONT, FontFamily::Proportional), ("Inter SemiBold", BOLD_FONT, bold_family()), ("JetBrains Mono", DIGIT_FONT, FontFamily::Monospace)] {
        fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_static(data)));
        fonts.families.entry(family).or_default().insert(0, name.into());
    }
    ctx.set_fonts(fonts);
    egui_material_icons::initialize(ctx);

    ctx.set_visuals_of(egui::Theme::Dark, DARK.visuals(egui::Visuals::dark()));
    ctx.set_visuals_of(egui::Theme::Light, LIGHT.visuals(egui::Visuals::light()));
    ctx.all_styles_mut(|style| {
        style.text_styles.insert(egui::TextStyle::Small, FontId::proportional(9.5));
        style.text_styles.insert(egui::TextStyle::Heading, FontId::new(16.0, bold_family()));
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
    });
}

/// Text for names and section headings.
pub fn bold(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).family(bold_family()).strong()
}

/// A small label in capitals, as below the icons of the sidebar.
pub fn caption(ui: &egui::Ui, text: &str, size: f32, colour: Color32) -> Arc<egui::Galley> {
    spaced(ui, text.to_uppercase(), FontId::proportional(size), colour, 0.4)
}

/// One line of text with some room between the letters.
pub fn spaced(ui: &egui::Ui, text: String, font_id: FontId, color: Color32, spacing: f32) -> Arc<egui::Galley> {
    let format = egui::TextFormat { extra_letter_spacing: spacing, ..egui::TextFormat::simple(font_id, color) };
    ui.painter().layout_job(egui::text::LayoutJob { break_on_newline: false, ..egui::text::LayoutJob::single_section(text, format) })
}

/// Draws a text with its middle at this point.
pub fn centred(ui: &egui::Ui, centre: egui::Pos2, text: Arc<egui::Galley>) {
    ui.painter().galley(centre - text.size() / 2.0, text, Color32::PLACEHOLDER);
}

/// Draws an icon with its middle at this point. Placed by what is drawn of the glyph: the
/// line it stands in is not centred on it.
pub fn icon_at(ui: &egui::Ui, centre: egui::Pos2, icon: MaterialIcon, size: f32, colour: Color32) {
    let glyph = ui.painter().layout_no_wrap(icon.codepoint.to_string(), FontId::new(size, icon.font_family()), colour);
    ui.painter().galley(centre - glyph.mesh_bounds.center().to_vec2(), glyph, colour);
}

/// What a tile shows above its caption.
pub enum Sign {
    Digit(char),
    Icon(MaterialIcon),
}

/// A key of the dial pad or a button of the call: a digit or an icon with a caption below.
pub struct Tile<'a> {
    pub sign: Sign,
    pub caption: &'a str,
    /// What a screen reader calls it.
    pub name: &'a str,
    /// Drawn as pressed, for a digit typed on the keyboard or a function that is on.
    pub lit: bool,
    /// A fill of its own, with white on it.
    pub fill: Option<Color32>,
}

impl Tile<'_> {
    pub fn show(self, ui: &mut egui::Ui, size: egui::Vec2) -> egui::Response {
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, ui.is_enabled(), self.name));
        let palette = Palette::of(ui);
        let pressed = self.lit || response.is_pointer_button_down_on();
        let marked = pressed || response.hovered() || response.has_focus();
        let (fill, border, sign, caption) = match self.fill {
            Some(fill) => (if marked { fill.gamma_multiply(0.85) } else { fill }, fill, Color32::WHITE, Color32::WHITE),
            None => {
                let fill = if pressed { palette.surface_pressed } else if marked { palette.surface_hovered } else { palette.surface };
                (fill, if marked { palette.accent } else { palette.border }, palette.strong, palette.muted)
            }
        };
        ui.painter().rect(rect, RADIUS, fill, Stroke::new(1.0, border), egui::StrokeKind::Inside);
        // Every digit stands at the same height, with letters below it or not.
        let centre = rect.center();
        match self.sign {
            Sign::Digit(digit) => {
                let digit = ui.painter().layout_no_wrap(digit.to_string(), FontId::monospace(20.0), sign);
                centred(ui, centre - egui::vec2(0.0, 6.0), digit);
            }
            Sign::Icon(icon) => icon_at(ui, centre - egui::vec2(0.0, 7.0), icon, 20.0, sign),
        }
        if !self.caption.is_empty() {
            let text = spaced(ui, self.caption.to_string(), FontId::proportional(9.0), caption, 0.4);
            // Not too close to the edge of a low key.
            centred(ui, centre + egui::vec2(0.0, (size.y / 2.0 - 9.0).min(13.0)), text);
        }
        response
    }
}

/// The square green call button with its glow.
pub fn call_button(ui: &mut egui::Ui, icon: MaterialIcon, name: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(CALL_BUTTON), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, ui.is_enabled(), name));
    let marked = response.hovered() || response.has_focus();
    if ui.is_enabled() {
        let glow = egui::Shadow { offset: [0, 2], blur: 22, spread: if marked { 3 } else { 0 }, color: CALL.gamma_multiply(0.35) };
        ui.painter().add(glow.as_shape(rect, RADIUS));
    }
    ui.painter().rect_filled(rect, RADIUS, if response.is_pointer_button_down_on() { CONFIRM } else { CALL });
    icon_at(ui, rect.center(), icon, 30.0, Color32::WHITE);
    response
}

/// Edge length of the call button.
pub const CALL_BUTTON: f32 = 66.0;
