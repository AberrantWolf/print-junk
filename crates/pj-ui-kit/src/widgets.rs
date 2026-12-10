//! Reusable Pressroom widgets: brass section eyebrows, two-column forms,
//! display-unit-aware (`mm` / `in`) length drag fields, segmented pill groups,
//! assumption chips, and notice cards.

use eframe::egui;
use pj_units::{Length, MeasurementUnit, PaperSize};
use std::path::PathBuf;

pub const STANDARD_PAPER_SIZES: &[(PaperSize, &str)] = PaperSize::STANDARD;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionKind {
    Core,
    Advanced,
}

#[derive(Debug, Clone, Copy)]
pub struct SectionSpec<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub help: Option<&'a str>,
    pub kind: SectionKind,
    pub default_open: bool,
}

impl<'a> SectionSpec<'a> {
    pub const fn core(id: &'a str, title: &'a str, help: &'a str) -> Self {
        Self {
            id,
            title,
            help: Some(help),
            kind: SectionKind::Core,
            default_open: true,
        }
    }

    pub const fn advanced(id: &'a str, title: &'a str, help: &'a str) -> Self {
        Self {
            id,
            title,
            help: Some(help),
            kind: SectionKind::Advanced,
            default_open: false,
        }
    }

    pub const fn plain(id: &'a str, title: &'a str, default_open: bool) -> Self {
        Self {
            id,
            title,
            help: None,
            kind: SectionKind::Core,
            default_open,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Success,
    Warning,
    Error,
}

fn paint_eyebrow(ui: &mut egui::Ui, title: &str, advanced: bool) {
    ui.horizontal(|ui| {
        let label = ui.label(
            egui::RichText::new(title.to_uppercase())
                .color(crate::theme::BRASS)
                .size(11.5)
                .strong(),
        );
        if advanced {
            ui.label(
                egui::RichText::new("ADVANCED")
                    .color(crate::theme::NEWSPRINT)
                    .size(9.0),
            );
        }
        let rest = ui.available_rect_before_wrap();
        if rest.width() > 12.0 {
            ui.painter().hline(
                (rest.left() + 6.0)..=rest.right(),
                label.rect.center().y,
                egui::Stroke::new(1.0_f32, crate::theme::HAIRLINE),
            );
        }
    });
}

/// Flat brass eyebrow section heading.
pub fn section_heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(6.0);
    paint_eyebrow(ui, text, false);
    ui.add_space(2.0);
}

/// Collapsible section with a brass eyebrow header.
pub fn options_section(
    ui: &mut egui::Ui,
    spec: SectionSpec<'_>,
    contents: impl FnOnce(&mut egui::Ui),
) {
    ui.add_space(6.0);
    egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        ui.make_persistent_id(spec.id),
        spec.default_open,
    )
    .show_header(ui, |ui| {
        paint_eyebrow(ui, spec.title, spec.kind == SectionKind::Advanced);
    })
    .body_unindented(|ui| {
        if let Some(help) = spec.help {
            ui.label(
                egui::RichText::new(help)
                    .color(crate::theme::NEWSPRINT)
                    .size(11.0),
            );
            ui.add_space(4.0);
        }
        contents(ui);
    });
}

/// Resizable Pressroom left control rail with a sticky bottom job-ticket bar
/// and a vertically scrollable body.
///
/// Locks the outer `egui::Panel::left` allocation to its current panel width so
/// dragging the resize handle works with zero latency while internal widget
/// layout changes across modes can never push or pull the panel width.
pub fn show_studio_rail<S>(
    ui: &mut egui::Ui,
    panel_id: &'static str,
    default_width: f32,
    width_range: std::ops::RangeInclusive<f32>,
    state: &mut S,
    show_sticky_bottom: impl FnOnce(&mut S, &mut egui::Ui),
    show_scroll_body: impl FnOnce(&mut S, &mut egui::Ui),
) {
    egui::Panel::left(panel_id)
        .resizable(true)
        .default_size(default_width)
        .size_range(width_range)
        .frame(
            egui::Frame::new()
                .fill(crate::theme::INK)
                .stroke(egui::Stroke::new(1.0_f32, crate::theme::HAIRLINE))
                .inner_margin(egui::Margin::symmetric(10, 6)),
        )
        .show(ui, |ui| {
            let locked_rect = ui.max_rect();
            ui.expand_to_include_rect(locked_rect);

            let mut rail_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(locked_rect)
                    .layout(*ui.layout()),
            );
            rail_ui.set_clip_rect(ui.clip_rect().intersect(locked_rect));

            egui::Panel::bottom((panel_id, "sticky_bottom"))
                .frame(
                    egui::Frame::new()
                        .fill(crate::theme::INK)
                        .stroke(egui::Stroke::new(1.0_f32, crate::theme::HAIRLINE))
                        .inner_margin(egui::Margin::symmetric(6, 8)),
                )
                .show(&mut rail_ui, |ui| {
                    let max_w = ui.max_rect().width();
                    ui.set_max_width(max_w);
                    show_sticky_bottom(state, ui);
                });

            egui::ScrollArea::vertical()
                .id_salt((panel_id, "scroll"))
                .auto_shrink([false, false])
                .show(&mut rail_ui, |ui| {
                    let max_w = ui.max_rect().width();
                    ui.set_max_width(max_w);
                    show_scroll_body(state, ui);
                    ui.add_space(10.0);
                });
        });
}

pub fn section(
    ui: &mut egui::Ui,
    id: &str,
    title: &str,
    default_open: bool,
    contents: impl FnOnce(&mut egui::Ui),
) {
    options_section(ui, SectionSpec::plain(id, title, default_open), contents);
}

/// Two-column `label : control` grid with a stable label-column baseline width.
pub fn form(ui: &mut egui::Ui, id: &str, contents: impl FnOnce(&mut egui::Ui)) {
    egui::Grid::new(id)
        .num_columns(2)
        .min_col_width(92.0)
        .spacing([10.0, ui.spacing().item_spacing.y.max(5.0)])
        .show(ui, contents);
}

pub fn form_row<R>(
    ui: &mut egui::Ui,
    label: &str,
    add_control: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.label(label);
    let result = ui.vertical(add_control).inner;
    ui.end_row();
    result
}

pub fn form_row_info<R>(
    ui: &mut egui::Ui,
    label: &str,
    info: &str,
    add_control: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(label).on_hover_text(info);
        info_icon(ui, info);
    });
    let result = ui.vertical(add_control).inner;
    ui.end_row();
    result
}

pub fn form_row_enabled<R>(
    ui: &mut egui::Ui,
    label: &str,
    enabled: bool,
    add_control: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.add_enabled(enabled, egui::Label::new(label));
    let result = ui
        .add_enabled_ui(enabled, |ui| ui.vertical(add_control).inner)
        .inner;
    ui.end_row();
    result
}

pub fn info_icon(ui: &mut egui::Ui, tooltip: &str) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(14.0, ui.spacing().interact_size.y),
        egui::Sense::hover(),
    );
    let c = rect.center();
    let color = crate::theme::NEWSPRINT;
    let painter = ui.painter();
    painter.circle_stroke(c, 5.2, egui::Stroke::new(1.0_f32, color));
    painter.circle_filled(egui::pos2(c.x, c.y - 2.2), 0.9, color);
    painter.line_segment(
        [egui::pos2(c.x, c.y - 0.3), egui::pos2(c.x, c.y + 2.7)],
        egui::Stroke::new(1.2_f32, color),
    );
    response.on_hover_text(tooltip);
}

pub fn num_field<T: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    value: &mut T,
    range: std::ops::RangeInclusive<T>,
    suffix: &str,
) -> bool {
    ui.add_sized(
        [72.0, ui.spacing().interact_size.y],
        egui::DragValue::new(value).range(range).suffix(suffix),
    )
    .changed()
}

/// Unit-aware `Length` field that edits cleanly in either `mm`, `in`, or `pt`
/// according to the user's global `MeasurementUnit` toggle.
pub fn length_field(
    ui: &mut egui::Ui,
    length: &mut Length,
    unit: MeasurementUnit,
    range_mm: std::ops::RangeInclusive<f64>,
) -> bool {
    match unit {
        MeasurementUnit::Millimeters => {
            let mut val = length.mm();
            let changed = ui
                .add_sized(
                    [78.0, ui.spacing().interact_size.y],
                    egui::DragValue::new(&mut val)
                        .range(range_mm)
                        .speed(0.2)
                        .fixed_decimals(1)
                        .suffix(" mm"),
                )
                .changed();
            if changed {
                *length = Length::from_mm(val);
            }
            changed
        }
        MeasurementUnit::Inches => {
            let min_in = *range_mm.start() / 25.4;
            let max_in = *range_mm.end() / 25.4;
            let mut val = length.inches();
            let changed = ui
                .add_sized(
                    [78.0, ui.spacing().interact_size.y],
                    egui::DragValue::new(&mut val)
                        .range(min_in..=max_in)
                        .speed(0.01)
                        .fixed_decimals(3)
                        .suffix(" in"),
                )
                .changed();
            if changed {
                *length = Length::from_inches(val);
            }
            changed
        }
        MeasurementUnit::Points => {
            let min_pt = Length::from_mm(*range_mm.start()).points();
            let max_pt = Length::from_mm(*range_mm.end()).points();
            let mut val = length.points();
            let changed = ui
                .add_sized(
                    [78.0, ui.spacing().interact_size.y],
                    egui::DragValue::new(&mut val)
                        .range(min_pt..=max_pt)
                        .speed(0.5)
                        .fixed_decimals(1)
                        .suffix(" pt"),
                )
                .changed();
            if changed {
                *length = Length::from_points(val);
            }
            changed
        }
    }
}

/// Format a `Length` according to `MeasurementUnit`.
pub fn format_length(length: Length, unit: MeasurementUnit) -> String {
    match unit {
        MeasurementUnit::Millimeters => format!("{:.1} mm", length.mm()),
        MeasurementUnit::Inches => format!("{:.2} in", length.inches()),
        MeasurementUnit::Points => format!("{:.1} pt", length.points()),
    }
}

/// Format a `Size` (`W × H`) according to `MeasurementUnit`.
pub fn format_size(size: pj_units::Size, unit: MeasurementUnit) -> String {
    match unit {
        MeasurementUnit::Millimeters => {
            format!("{:.1}×{:.1} mm", size.width.mm(), size.height.mm())
        }
        MeasurementUnit::Inches => {
            format!("{:.2}×{:.2} in", size.width.inches(), size.height.inches())
        }
        MeasurementUnit::Points => {
            format!("{:.0}×{:.0} pt", size.width.points(), size.height.points())
        }
    }
}

pub fn enum_combo<T>(ui: &mut egui::Ui, id: &str, value: &mut T, options: &[(T, &str)]) -> bool
where
    T: PartialEq + Clone,
{
    let mut changed = false;
    let current = options
        .iter()
        .find(|(v, _)| v == value)
        .map_or("Custom", |(_, t)| *t);
    egui::ComboBox::from_id_salt(id)
        .selected_text(current)
        .width(ui.available_width().max(80.0))
        .truncate()
        .show_ui(ui, |ui| {
            for (option_value, option_text) in options {
                changed |= ui
                    .selectable_value(value, option_value.clone(), *option_text)
                    .changed();
            }
        });
    changed
}

/// Checkbox whose label wraps cleanly inside narrow rail form columns instead
/// of forcing an `egui::Grid` wider than the rail.
pub fn wrapped_checkbox(ui: &mut egui::Ui, checked: &mut bool, label: &str) -> egui::Response {
    ui.scope(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        ui.checkbox(checked, label)
    })
    .inner
}

/// Framed selectable pill whose layout box is invariant across inactive,
/// hovered, and selected states.
pub fn selectable_pill(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    ui.add(egui::Button::selectable(selected, label).frame_when_inactive(true))
}

pub fn button_group<T>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str)]) -> bool
where
    T: PartialEq + Clone,
{
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (option_value, option_text) in options {
            let is_selected = *value == *option_value;
            if selectable_pill(ui, is_selected, option_text).clicked() && !is_selected {
                *value = option_value.clone();
                changed = true;
            }
        }
    });
    changed
}

/// Global `mm | in` segmented toggle for the top bar.
pub fn unit_toggle(ui: &mut egui::Ui, unit: &mut MeasurementUnit) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let is_mm = *unit == MeasurementUnit::Millimeters;
        if selectable_pill(ui, is_mm, "mm")
            .on_hover_text("Display measurements in millimeters")
            .clicked()
            && !is_mm
        {
            *unit = MeasurementUnit::Millimeters;
            changed = true;
        }
        let is_in = *unit == MeasurementUnit::Inches;
        if selectable_pill(ui, is_in, "in")
            .on_hover_text("Display measurements in inches")
            .clicked()
            && !is_in
        {
            *unit = MeasurementUnit::Inches;
            changed = true;
        }
    });
    changed
}

/// Subtle Tier-1 assumption chip with an optional 1-click undo/action button.
pub fn assumption_chip(ui: &mut egui::Ui, text: &str, action_label: Option<&str>) -> bool {
    let mut triggered = false;
    egui::Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(egui::Stroke::new(1.0_f32, crate::theme::HAIRLINE))
        .corner_radius(egui::CornerRadius::same(3))
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new("●")
                        .color(crate::theme::PRESS_BLUE)
                        .size(10.0),
                );
                ui.label(
                    egui::RichText::new(text)
                        .color(crate::theme::NEWSPRINT)
                        .size(11.5),
                );
                if let Some(btn) = action_label
                    && ui.small_button(btn).clicked()
                {
                    triggered = true;
                }
            });
        });
    triggered
}

pub fn notice(ui: &mut egui::Ui, kind: NoticeKind, message: &str) {
    let (symbol, color) = match kind {
        NoticeKind::Info => ("ℹ", crate::theme::PRESS_BLUE),
        NoticeKind::Success => ("✓", crate::theme::SAGE_OK),
        NoticeKind::Warning => ("⚠", crate::theme::BRASS),
        NoticeKind::Error => ("⛔", crate::theme::VERMILION),
    };
    egui::Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(egui::Stroke::new(1.0_f32, color.gamma_multiply(0.55)))
        .corner_radius(egui::CornerRadius::same(3))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(symbol).color(color).strong());
                ui.add(egui::Label::new(message).wrap());
            });
        });
}

/// Notice card with 1-click fix action buttons (used for Tier-2/3 preflight findings).
pub fn actionable_notice<A: Clone>(
    ui: &mut egui::Ui,
    kind: NoticeKind,
    message: &str,
    actions: &[(String, A)],
) -> Option<A> {
    let (symbol, color) = match kind {
        NoticeKind::Info => ("ℹ", crate::theme::PRESS_BLUE),
        NoticeKind::Success => ("✓", crate::theme::SAGE_OK),
        NoticeKind::Warning => ("⚠", crate::theme::BRASS),
        NoticeKind::Error => ("⛔", crate::theme::VERMILION),
    };
    let mut chosen = None;
    egui::Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(egui::Stroke::new(1.0_f32, color.gamma_multiply(0.65)))
        .corner_radius(egui::CornerRadius::same(3))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(symbol).color(color).strong());
                ui.add(egui::Label::new(message).wrap());
            });
            if !actions.is_empty() {
                ui.add_space(3.0);
                ui.horizontal_wrapped(|ui| {
                    for (label, payload) in actions {
                        if ui.small_button(label).clicked() {
                            chosen = Some(payload.clone());
                        }
                    }
                });
            }
        });
    chosen
}

pub struct FileListEditor<'a> {
    files: &'a mut Vec<PathBuf>,
    changed: bool,
}

impl<'a> FileListEditor<'a> {
    pub fn new(files: &'a mut Vec<PathBuf>) -> Self {
        Self {
            files,
            changed: false,
        }
    }

    pub fn show(mut self, ui: &mut egui::Ui) -> (bool, Option<usize>) {
        if self.files.is_empty() {
            ui.label(
                egui::RichText::new("Drop PDF files anywhere or click Add PDFs…")
                    .color(crate::theme::NEWSPRINT)
                    .italics(),
            );
            return (false, None);
        }

        let mut to_remove = None;
        let mut to_move_up = None;
        let mut to_move_down = None;
        let mut clicked_idx = None;

        for (idx, path) in self.files.iter().enumerate() {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(idx > 0, egui::Button::new("▲").small())
                    .clicked()
                {
                    to_move_up = Some(idx);
                }
                if ui
                    .add_enabled(idx + 1 < self.files.len(), egui::Button::new("▼").small())
                    .clicked()
                {
                    to_move_down = Some(idx);
                }
                let file_name = path.file_name().map_or_else(
                    || path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                if ui
                    .selectable_label(false, format!("{}. {}", idx + 1, file_name))
                    .on_hover_text(path.display().to_string())
                    .clicked()
                {
                    clicked_idx = Some(idx);
                }
                if ui
                    .small_button("✖")
                    .on_hover_text("Remove source")
                    .clicked()
                {
                    to_remove = Some(idx);
                }
            });
        }

        if let Some(idx) = to_move_up {
            self.files.swap(idx, idx - 1);
            self.changed = true;
        }
        if let Some(idx) = to_move_down {
            self.files.swap(idx, idx + 1);
            self.changed = true;
        }
        if let Some(idx) = to_remove {
            self.files.remove(idx);
            self.changed = true;
        }

        (self.changed, clicked_idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_input_with_pointer(screen: egui::Rect, pointer: Option<egui::Pos2>) -> egui::RawInput {
        let mut events = Vec::new();
        if let Some(pos) = pointer {
            events.push(egui::Event::PointerMoved(pos));
        } else {
            events.push(egui::Event::PointerGone);
        }
        egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        }
    }

    #[test]
    fn selectable_pills_and_labels_do_not_oscillate_on_hover_near_wrap_edge() {
        let ctx = egui::Context::default();
        crate::fonts::setup_fonts(&ctx);
        crate::theme::apply(&ctx);

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));

        // First measure exact natural widths of two pills so we can set the wrap
        // container width to their exact single-line boundary (+0.5 px).
        let mut ltr_rect = egui::Rect::NOTHING;
        let mut rtl_rect = egui::Rect::NOTHING;
        ctx.run_ui(raw_input_with_pointer(screen, None), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ltr_rect = selectable_pill(ui, true, "LTR (Left Spine)").rect;
                rtl_rect = selectable_pill(ui, false, "RTL (Right Spine)").rect;
            });
        })
        .textures_delta
        .clear();
        let exact_wrap_width = ltr_rect.width() + 6.0 + rtl_rect.width() + 0.5;

        // Run 2 unhovered frames to settle, then 6 frames with pointer hovering
        // right over the RTL pill. Its rect must stay bit-for-bit identical.
        let mut unhovered_rtl = egui::Rect::NOTHING;
        for _ in 0..2 {
            ctx.run_ui(raw_input_with_pointer(screen, None), |ui| {
                ui.set_max_width(exact_wrap_width);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let _ = selectable_pill(ui, true, "LTR (Left Spine)");
                    unhovered_rtl = selectable_pill(ui, false, "RTL (Right Spine)").rect;
                });
            })
            .textures_delta
            .clear();
        }

        let hover_pos = unhovered_rtl.center();
        for frame in 0..6 {
            let mut hovered_rtl = egui::Rect::NOTHING;
            ctx.run_ui(raw_input_with_pointer(screen, Some(hover_pos)), |ui| {
                ui.set_max_width(exact_wrap_width);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let _ = selectable_pill(ui, true, "LTR (Left Spine)");
                    hovered_rtl = selectable_pill(ui, false, "RTL (Right Spine)").rect;
                });
            })
            .textures_delta
            .clear();
            assert_eq!(
                hovered_rtl, unhovered_rtl,
                "RTL pill rect changed on hovered frame {frame}"
            );
        }
    }

    #[test]
    fn form_rows_in_studio_rail_stay_aligned_and_panel_width_stays_locked() {
        let ctx = egui::Context::default();
        crate::fonts::setup_fonts(&ctx);
        crate::theme::apply(&ctx);

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0));

        for step in 0..6 {
            let mut mode = u8::try_from(step % 3).unwrap_or(0);
            let mut row_label_ys = Vec::new();

            let mut panel_id = egui::Id::NULL;
            let mut out = ctx.run_ui(raw_input_with_pointer(screen, None), |ui| {
                panel_id = ui.scope_id().with("test_locked_rail");
                row_label_ys.clear();
                show_studio_rail(
                    ui,
                    "test_locked_rail",
                    382.0,
                    330.0..=520.0,
                    &mut mode,
                    |_mode, ui| {
                        ui.label("JOB TICKET");
                    },
                    |mode, ui| {
                        form(ui, "test_rail_form", |ui| {
                            row_label_ys.push(ui.cursor().top());
                            let _ = form_row(ui, "Mode", |ui| {
                                button_group(
                                    ui,
                                    mode,
                                    &[(0, "Alpha"), (1, "Bravo Mode"), (2, "Charlie Wide Mode")],
                                )
                            });

                            row_label_ys.push(ui.cursor().top());
                            let _ = form_row_info(ui, "Sizing", "Tooltip details", |ui| {
                                // Multi-widget control cell (ComboBox + extra row in mode 2)
                                let mut choice = *mode;
                                let changed = enum_combo(
                                    ui,
                                    "test_combo",
                                    &mut choice,
                                    &[
                                        (
                                            0,
                                            "Very Long Option Label That Must Truncate Cleanly Inside Rail",
                                        ),
                                        (1, "Second Long Option Label For Press Sheet Selection"),
                                        (2, "Custom Size With Secondary Editors Below"),
                                    ],
                                );
                                if *mode == 2 {
                                    ui.horizontal(|ui| {
                                        let mut len = Length::from_mm(148.0);
                                        let _ = length_field(
                                            ui,
                                            &mut len,
                                            MeasurementUnit::Millimeters,
                                            10.0..=500.0,
                                        );
                                        ui.label("×");
                                        let _ = length_field(
                                            ui,
                                            &mut len,
                                            MeasurementUnit::Millimeters,
                                            10.0..=500.0,
                                        );
                                    });
                                }
                                changed
                            });
                        });
                    },
                );
            });
            out.textures_delta.clear();

            let panel_state = egui::containers::panel::PanelState::load(&ctx, panel_id)
                .expect("panel state persisted");
            assert!(
                (panel_state.outer_rect.width() - 382.0).abs() < 0.5,
                "rail width drifted to {} on step {step}",
                panel_state.outer_rect.width()
            );
            assert!(
                row_label_ys[1] > row_label_ys[0] + 18.0 && row_label_ys[1] < row_label_ys[0] + 90.0,
                "unexpected row Y progression: {row_label_ys:?}"
            );
        }
    }
}
