//! "Pressroom" theme — a cohesive visual identity for the Print Junk suite,
//! drawn from the print/bindery world: an ink ground, paper-toned text, and
//! spot-ink accents (registration vermilion + brass furniture + press blue).

use eframe::egui;
use egui::{Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, vec2};

/// Warm near-black ground for panels.
pub const INK: Color32 = Color32::from_rgb(21, 20, 15);
/// Slightly raised ink for windows / popups.
pub const INK_RAISED: Color32 = Color32::from_rgb(30, 28, 22);
/// Deepest ink for insets and the preview press bed.
pub const INK_DEEP: Color32 = Color32::from_rgb(14, 13, 10);
/// Resting fill for interactive widgets (buttons, combo boxes).
pub const INK_WIDGET: Color32 = Color32::from_rgb(44, 41, 33);
/// Primary text — warm paper stock.
pub const PAPER: Color32 = Color32::from_rgb(231, 224, 207);
/// Secondary text / labels — newsprint gray.
pub const NEWSPRINT: Color32 = Color32::from_rgb(154, 148, 134);
/// Hairline rules and widget outlines — warm, low-contrast.
pub const HAIRLINE: Color32 = Color32::from_rgb(58, 55, 45);
/// Registration vermilion — the active/selected spot ink and blocker highlight.
pub const VERMILION: Color32 = Color32::from_rgb(210, 59, 42);
/// Darker vermilion selection fill.
pub const VERMILION_INK: Color32 = Color32::from_rgb(120, 40, 30);
/// Brass furniture — hover/secondary highlight, warnings, and section eyebrows.
pub const BRASS: Color32 = Color32::from_rgb(181, 137, 60);
/// Cool press blue for informational guides, fold lines, and links.
pub const PRESS_BLUE: Color32 = Color32::from_rgb(94, 150, 178);
/// Pressman's sage ink for pass/healthy indicators.
pub const SAGE_OK: Color32 = Color32::from_rgb(104, 166, 112);

const BRASS_INK: Color32 = Color32::from_rgb(58, 46, 22);
const VERMILION_TINT: Color32 = Color32::from_rgb(58, 26, 18);

/// Apply the Pressroom theme to an egui context.
pub fn apply(ctx: &egui::Context) {
    let mut style = (*ctx.global_style()).clone();

    style.text_styles = [
        (
            TextStyle::Heading,
            FontId::new(20.0, FontFamily::Name("display".into())),
        ),
        (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
        (
            TextStyle::Button,
            FontId::new(13.5, FontFamily::Proportional),
        ),
        (
            TextStyle::Small,
            FontId::new(11.5, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(12.5, FontFamily::Monospace),
        ),
    ]
    .into();

    style.drag_value_text_style = TextStyle::Monospace;

    style.spacing.item_spacing = vec2(8.0, 6.0);
    style.spacing.button_padding = vec2(8.0, 4.0);
    style.spacing.indent = 14.0;
    style.spacing.interact_size.y = 22.0;

    let mut v = egui::Visuals::dark();
    v.override_text_color = Some(PAPER);
    v.panel_fill = INK;
    v.window_fill = INK_RAISED;
    v.extreme_bg_color = INK_DEEP;
    v.faint_bg_color = Color32::from_rgb(26, 24, 19);
    v.hyperlink_color = PRESS_BLUE;
    v.warn_fg_color = BRASS;
    v.error_fg_color = VERMILION;
    v.window_stroke = Stroke::new(1.0_f32, HAIRLINE);

    v.selection.bg_fill = VERMILION_INK;
    v.selection.stroke = Stroke::new(1.0_f32, PAPER);

    let radius = CornerRadius::same(3);
    v.window_corner_radius = radius;
    v.menu_corner_radius = radius;
    v.window_shadow = egui::epaint::Shadow::NONE;
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 12,
        spread: 0,
        color: Color32::from_black_alpha(120),
    };

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = INK;
    w.noninteractive.weak_bg_fill = INK;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, HAIRLINE);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, NEWSPRINT);
    w.noninteractive.corner_radius = radius;

    w.inactive.bg_fill = INK_WIDGET;
    w.inactive.weak_bg_fill = INK_WIDGET;
    // Keep `inactive.bg_stroke` at `Stroke::NONE` (egui 0.34's `Button::selectable`
    // subtracts `inactive.bg_stroke.width` from `inner_margin` while omitting the
    // frame stroke when inactive, which otherwise makes unselected pills 2 px
    // smaller at rest and causes hover/wrap oscillation).
    w.inactive.bg_stroke = Stroke::NONE;
    w.inactive.fg_stroke = Stroke::new(1.0_f32, PAPER);
    w.inactive.corner_radius = radius;

    w.hovered.bg_fill = BRASS_INK;
    w.hovered.weak_bg_fill = BRASS_INK;
    w.hovered.bg_stroke = Stroke::new(1.0_f32, BRASS);
    w.hovered.fg_stroke = Stroke::new(1.0_f32, PAPER);
    w.hovered.corner_radius = radius;

    w.active.bg_fill = VERMILION_TINT;
    w.active.weak_bg_fill = VERMILION_TINT;
    w.active.bg_stroke = Stroke::new(1.0_f32, VERMILION);
    w.active.fg_stroke = Stroke::new(1.0_f32, PAPER);
    w.active.corner_radius = radius;

    w.open.bg_fill = INK_WIDGET;
    w.open.weak_bg_fill = INK_WIDGET;
    w.open.bg_stroke = Stroke::new(1.0_f32, HAIRLINE);
    w.open.fg_stroke = Stroke::new(1.0_f32, PAPER);
    w.open.corner_radius = radius;

    style.visuals = v;
    ctx.set_global_style(style);
}
