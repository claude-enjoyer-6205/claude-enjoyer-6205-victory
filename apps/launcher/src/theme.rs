//! The launcher's look, in one place: deep charcoal, a violet accent,
//! rounded cards with faint borders, roomy spacing.

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Vec2,
};

pub const BG: Color32 = Color32::from_rgb(0x16, 0x16, 0x1a);
pub const SIDEBAR: Color32 = Color32::from_rgb(0x12, 0x12, 0x16);
pub const PANEL: Color32 = Color32::from_rgb(0x1f, 0x1f, 0x25);
pub const PANEL_HI: Color32 = Color32::from_rgb(0x28, 0x28, 0x30);
pub const BORDER: Color32 = Color32::from_rgb(0x2e, 0x2e, 0x38);
pub const ACCENT: Color32 = Color32::from_rgb(0x8a, 0x4d, 0xff);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0xa4, 0x76, 0xff);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(0x3a, 0x26, 0x66);
pub const TEXT: Color32 = Color32::from_rgb(0xf2, 0xf2, 0xf5);
pub const MUTED: Color32 = Color32::from_rgb(0x9a, 0x9a, 0xa6);
pub const GOOD: Color32 = Color32::from_rgb(0x5f, 0xd0, 0x8a);
pub const WARN: Color32 = Color32::from_rgb(0xf0, 0xb4, 0x50);
pub const BAD: Color32 = Color32::from_rgb(0xff, 0x5f, 0x6a);

pub const RADIUS: u8 = 8;

/// The sizes of things, for the normal window and for Steam Deck mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    pub body: f32,
    pub heading: f32,
    pub hero: f32,
    pub sidebar: f32,
    pub play_button: Vec2,
}

impl Scale {
    pub fn new(deck: bool) -> Scale {
        if deck {
            Scale {
                body: 20.0,
                heading: 26.0,
                hero: 46.0,
                sidebar: 200.0,
                play_button: Vec2::new(260.0, 72.0),
            }
        } else {
            Scale {
                body: 14.5,
                heading: 19.0,
                hero: 38.0,
                sidebar: 180.0,
                play_button: Vec2::new(200.0, 56.0),
            }
        }
    }
}

pub fn apply(ctx: &egui::Context, scale: Scale) {
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.text_styles = [
        (
            TextStyle::Small,
            FontId::new(scale.body * 0.82, FontFamily::Proportional),
        ),
        (
            TextStyle::Body,
            FontId::new(scale.body, FontFamily::Proportional),
        ),
        (
            TextStyle::Button,
            FontId::new(scale.body, FontFamily::Proportional),
        ),
        (
            TextStyle::Heading,
            FontId::new(scale.heading, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(scale.body * 0.86, FontFamily::Monospace),
        ),
    ]
    .into();
    let s = &mut style.spacing;
    s.item_spacing = Vec2::new(10.0, 8.0) * (scale.body / 14.5);
    s.button_padding = Vec2::new(12.0, 6.0) * (scale.body / 14.5);
    s.interact_size.y = scale.body * 1.9;
    s.window_margin = Margin::same(14);

    let v = &mut style.visuals;
    v.dark_mode = true;
    v.override_text_color = None;
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::same(RADIUS);
    v.menu_corner_radius = CornerRadius::same(RADIUS);
    v.extreme_bg_color = Color32::from_rgb(0x0f, 0x0f, 0x13);
    v.faint_bg_color = PANEL;
    v.code_bg_color = Color32::from_rgb(0x0f, 0x0f, 0x13);
    v.hyperlink_color = ACCENT_HOVER;
    v.warn_fg_color = WARN;
    v.error_fg_color = BAD;
    v.selection.bg_fill = ACCENT_DIM;
    v.selection.stroke = Stroke::new(2.0, ACCENT_HOVER);
    let r = CornerRadius::same(6);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = PANEL;
    w.noninteractive.weak_bg_fill = PANEL;
    w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    w.noninteractive.corner_radius = r;
    w.inactive.bg_fill = PANEL_HI;
    w.inactive.weak_bg_fill = PANEL_HI;
    w.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.inactive.corner_radius = r;
    w.hovered.bg_fill = Color32::from_rgb(0x34, 0x30, 0x44);
    w.hovered.weak_bg_fill = Color32::from_rgb(0x34, 0x30, 0x44);
    w.hovered.bg_stroke = Stroke::new(1.0, ACCENT_HOVER);
    w.hovered.fg_stroke = Stroke::new(1.5, TEXT);
    w.hovered.corner_radius = r;
    w.active.bg_fill = ACCENT;
    w.active.weak_bg_fill = ACCENT;
    w.active.bg_stroke = Stroke::new(1.0, ACCENT_HOVER);
    w.active.fg_stroke = Stroke::new(2.0, Color32::WHITE);
    w.active.corner_radius = r;
    w.open = w.hovered;
    // The same look whatever the system's light/dark preference.
    ctx.set_style_of(egui::Theme::Light, style.clone());
    ctx.set_style_of(egui::Theme::Dark, style);
}

/// A rounded card.
pub fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(RADIUS))
        .inner_margin(Margin::same(14))
}

/// The accent ring around a widget that has the keyboard/gamepad focus.
pub fn focus_ring(ui: &egui::Ui, response: &egui::Response) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.expand(3.0),
            CornerRadius::same(RADIUS),
            Stroke::new(3.0, ACCENT_HOVER),
            egui::StrokeKind::Outside,
        );
    }
}

/// A big filled accent button.
pub fn accent_button(ui: &mut egui::Ui, text: &str, size: Vec2, font: f32) -> egui::Response {
    let label = egui::RichText::new(text)
        .size(font)
        .strong()
        .color(Color32::WHITE);
    let button = egui::Button::new(label)
        .fill(ACCENT)
        .corner_radius(CornerRadius::same(RADIUS))
        .min_size(size);
    let response = ui.add(button);
    if response.hovered() {
        ui.painter().rect_filled(
            response.rect,
            CornerRadius::same(RADIUS),
            ACCENT_HOVER.gamma_multiply(0.25),
        );
    }
    focus_ring(ui, &response);
    response
}
