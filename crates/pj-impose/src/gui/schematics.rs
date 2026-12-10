//! Custom-painted bindery schematic widgets:
//! - Folding format tiles (`Folio`, `Quarto`, `Octavo`) showing grid cells,
//!   spine folds, and slit-open top folds.
//! - Flat cut-and-stack tiles (`1-Up`, `2-Up Cut & Stack`, `4-Up Cut & Stack`,
//!   `2-Up Side-by-Side`).
//! - Live visual Signature Schedule bar (`[16][16][16][12] · 4 sigs · 0 blanks`).

use eframe::egui;
use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, vec2};
use pj_imposition::{FlatArrangement, PageArrangement, PlannedSignature};
use pj_ui_kit::theme::{
    BRASS, HAIRLINE, INK_DEEP, INK_WIDGET, NEWSPRINT, PAPER, PRESS_BLUE, VERMILION,
};

/// Interactive 3-tile selector for signature folding formats (`Folio`, `Quarto`, `Octavo`).
pub fn arrangement_tiles(ui: &mut egui::Ui, current: &mut PageArrangement) -> bool {
    let mut changed = false;
    let specs = [
        (PageArrangement::Folio, "Folio", "4 pp / sheet", (2, 1)),
        (PageArrangement::Quarto, "Quarto", "8 pp / sheet", (2, 2)),
        (PageArrangement::Octavo, "Octavo", "16 pp / sheet", (4, 2)),
    ];
    let avail = ui.available_width();
    let spacing = 6.0;
    let tile_w = ((avail - spacing * 2.0) / 3.0).max(72.0);
    let tile_h = 74.0;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        for (arr, title, subtitle, (cols, rows)) in specs {
            let selected = *current == arr;
            let (rect, resp) = ui.allocate_exact_size(vec2(tile_w, tile_h), Sense::click());
            if resp.clicked() && !selected {
                *current = arr;
                changed = true;
            }
            paint_tile_chrome(ui, rect, selected, resp.hovered());

            // Mini sheet diagram in upper half
            let diagram = Rect::from_min_max(
                Pos2::new(rect.left() + 14.0, rect.top() + 7.0),
                Pos2::new(rect.right() - 14.0, rect.top() + 39.0),
            );
            let painter = ui.painter();
            painter.rect_filled(diagram, 1.5, INK_DEEP);
            painter.rect_stroke(
                diagram,
                1.5,
                Stroke::new(1.0_f32, if selected { PAPER } else { NEWSPRINT }),
                StrokeKind::Inside,
            );

            // Vertical fold(s)
            for c in 1..cols {
                let x = diagram.left() + diagram.width() * (c as f32 / cols as f32);
                let color = if c * 2 == cols { PRESS_BLUE } else { BRASS };
                painter.vline(x, diagram.y_range(), Stroke::new(1.2_f32, color));
            }
            // Horizontal slit-open fold
            for r in 1..rows {
                let y = diagram.top() + diagram.height() * (r as f32 / rows as f32);
                paint_dashed_hline(
                    painter,
                    diagram.left() + 2.0,
                    diagram.right() - 2.0,
                    y,
                    BRASS,
                );
            }

            painter.text(
                Pos2::new(rect.center().x, rect.bottom() - 21.0),
                Align2::CENTER_CENTER,
                title,
                FontId::proportional(12.5),
                PAPER,
            );
            painter.text(
                Pos2::new(rect.center().x, rect.bottom() - 8.0),
                Align2::CENTER_CENTER,
                subtitle,
                FontId::monospace(10.0),
                NEWSPRINT,
            );
        }
    });
    changed
}

/// Interactive 4-tile selector for flat cut-leaf layouts (`1-Up`, `2-Up Cut & Stack`,
/// `4-Up Cut & Stack`, `2-Up Side-by-Side`).
pub fn flat_arrangement_tiles(ui: &mut egui::Ui, current: &mut FlatArrangement) -> bool {
    let mut changed = false;
    let specs = [
        (
            FlatArrangement::TwoUpCutAndStack,
            "2-Up Stack",
            "Cut once, stack",
            (2, 1),
        ),
        (
            FlatArrangement::FourUpCutAndStack,
            "4-Up Stack",
            "Cut 2×2, stack",
            (2, 2),
        ),
        (
            FlatArrangement::OneUp,
            "1-Up Single",
            "1 leaf / sheet",
            (1, 1),
        ),
        (
            FlatArrangement::TwoUpSequential,
            "2-Up Seq",
            "Side-by-side",
            (2, 1),
        ),
    ];

    let avail = ui.available_width();
    let spacing = 6.0;
    let tile_w = ((avail - spacing) / 2.0).max(96.0);
    let tile_h = 56.0;

    egui::Grid::new("flat_tiles_grid")
        .num_columns(2)
        .spacing([spacing, spacing])
        .show(ui, |ui| {
            for (idx, (arr, title, subtitle, (cols, rows))) in specs.into_iter().enumerate() {
                let selected = *current == arr;
                let (rect, resp) = ui.allocate_exact_size(vec2(tile_w, tile_h), Sense::click());
                if resp.clicked() && !selected {
                    *current = arr;
                    changed = true;
                }
                paint_tile_chrome(ui, rect, selected, resp.hovered());

                let diagram = Rect::from_min_size(
                    Pos2::new(rect.left() + 8.0, rect.top() + 10.0),
                    vec2(34.0, 36.0),
                );
                let painter = ui.painter();
                painter.rect_filled(diagram, 1.5, INK_DEEP);
                painter.rect_stroke(
                    diagram,
                    1.5,
                    Stroke::new(1.0_f32, NEWSPRINT),
                    StrokeKind::Inside,
                );
                for c in 1..cols {
                    let x = diagram.left() + diagram.width() * (c as f32 / cols as f32);
                    painter.vline(x, diagram.y_range(), Stroke::new(1.0_f32, VERMILION));
                }
                for r in 1..rows {
                    let y = diagram.top() + diagram.height() * (r as f32 / rows as f32);
                    painter.hline(diagram.x_range(), y, Stroke::new(1.0_f32, VERMILION));
                }

                painter.text(
                    Pos2::new(diagram.right() + 8.0, rect.center().y - 7.0),
                    Align2::LEFT_CENTER,
                    title,
                    FontId::proportional(12.0),
                    PAPER,
                );
                painter.text(
                    Pos2::new(diagram.right() + 8.0, rect.center().y + 8.0),
                    Align2::LEFT_CENTER,
                    subtitle,
                    FontId::monospace(10.0),
                    NEWSPRINT,
                );

                if idx % 2 == 1 {
                    ui.end_row();
                }
            }
        });
    changed
}

/// Visual Signature Schedule bar showing proportional blocks for every planned
/// signature (`[16][16][16][12]`) and highlighting any trailing blank pages.
pub fn signature_schedule_bar(
    ui: &mut egui::Ui,
    signatures: &[PlannedSignature],
    pages_per_sheet: usize,
) {
    if signatures.is_empty() {
        return;
    }
    let total_sheets: usize = signatures.iter().map(PlannedSignature::sheet_count).sum();
    let total_blanks: usize = signatures.iter().map(|s| s.padding_pages).sum();

    ui.add_space(4.0);
    let bar_h = 22.0;
    let width = ui.available_width().max(120.0);
    let (bar_rect, _) = ui.allocate_exact_size(vec2(width, bar_h), Sense::hover());
    let painter = ui.painter();

    let max_display = signatures.len().min(20);
    let gap = 2.0_f32;
    let shown_sheets: usize = signatures[..max_display]
        .iter()
        .map(PlannedSignature::sheet_count)
        .sum::<usize>()
        .max(1);
    let usable_w = (bar_rect.width() - gap * (max_display.saturating_sub(1) as f32)).max(20.0);

    let mut cursor_x = bar_rect.left();
    for sig in &signatures[..max_display] {
        let sheets = sig.sheet_count();
        let pages = sheets * pages_per_sheet;
        let w = (usable_w * (sheets as f32 / shown_sheets as f32)).max(8.0);
        let seg = Rect::from_min_size(
            Pos2::new(cursor_x, bar_rect.top()),
            vec2(w.min(bar_rect.right() - cursor_x), bar_h),
        );
        let fill = if sig.padding_pages > 0 {
            Color32::from_rgb(72, 54, 24)
        } else {
            Color32::from_rgb(38, 56, 68)
        };
        let border = if sig.padding_pages > 0 {
            BRASS
        } else {
            PRESS_BLUE
        };
        painter.rect_filled(seg, CornerRadius::same(2), fill);
        painter.rect_stroke(
            seg,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, border),
            StrokeKind::Inside,
        );
        if seg.width() >= 20.0 {
            painter.text(
                seg.center(),
                Align2::CENTER_CENTER,
                format!("{pages}"),
                FontId::monospace(10.0),
                PAPER,
            );
        }
        cursor_x = seg.right() + gap;
    }

    let summary = if signatures.len() == 1 {
        format!(
            "1 signature · {total_sheets} sheets ({} pp) · {total_blanks} padding blanks",
            total_sheets * pages_per_sheet
        )
    } else if signatures.len() > max_display {
        format!(
            "{} signatures (+{} more) · {total_sheets} sheets · {total_blanks} padding blanks",
            signatures.len(),
            signatures.len() - max_display
        )
    } else {
        format!(
            "{} signatures · {total_sheets} sheets · {total_blanks} padding blanks",
            signatures.len()
        )
    };
    ui.label(
        egui::RichText::new(summary)
            .color(NEWSPRINT)
            .size(11.0)
            .monospace(),
    );
}

fn paint_tile_chrome(ui: &egui::Ui, rect: Rect, selected: bool, hovered: bool) {
    let fill = if selected {
        Color32::from_rgb(54, 26, 20)
    } else if hovered {
        Color32::from_rgb(48, 40, 24)
    } else {
        INK_WIDGET
    };
    let stroke = if selected {
        Stroke::new(1.4_f32, VERMILION)
    } else if hovered {
        Stroke::new(1.0_f32, BRASS)
    } else {
        Stroke::new(1.0_f32, HAIRLINE)
    };
    ui.painter().rect_filled(rect, CornerRadius::same(3), fill);
    ui.painter()
        .rect_stroke(rect, CornerRadius::same(3), stroke, StrokeKind::Inside);
}

pub fn paint_dashed_hline(painter: &egui::Painter, x0: f32, x1: f32, y: f32, color: Color32) {
    let dash = 4.0;
    let gap = 3.0;
    let mut x = x0;
    while x < x1 {
        let end = (x + dash).min(x1);
        painter.line_segment(
            [Pos2::new(x, y), Pos2::new(end, y)],
            Stroke::new(1.1_f32, color),
        );
        x += dash + gap;
    }
}
