//! Printer and bindery marks are planned as pure geometry before PDF emission.
//!
//! - **Collation marks**: Stepped solid blocks straddling the vertical spine
//!   fold on the *outermost sheet's front face only* so a visible diagonal
//!   staircase wraps around the exterior folded spines.
//! - **Sewing station marks**: Discreet awl-piercing ticks (head/tail kettle
//!   stitches + evenly spaced cord/tape stations) drawn on the *innermost
//!   sheet's inner spine fold only* so ink never appears on the outer spine.
//! - **Sheet / Signature slugs**: Optional micro-labels (`Sig 2/8 · Sheet 1/4`)
//!   placed strictly in outside waste clearance when sufficient margin exists.

use crate::{MarkOffset, PlannedPlacement, PlannedSignature, ProductionMarks, SheetFace};
use pj_units::{Insets, Length, Point, Rect, Size};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkLine {
    pub start: Point,
    pub end: Point,
}

impl MarkLine {
    pub fn bounds(self, weight: Length) -> Rect {
        let half = weight.points() / 2.0;
        Rect::from_points(
            self.start.x.points().min(self.end.x.points()) - half,
            self.start.y.points().min(self.end.y.points()) - half,
            self.start.x.points().max(self.end.x.points()) + half,
            self.start.y.points().max(self.end.y.points()) + half,
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SlugLabel {
    pub position: Point,
    pub font_size_pt: f64,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct PlannedMarks {
    pub lines: Vec<MarkLine>,
    pub filled_rects: Vec<Rect>,
    pub slugs: Vec<SlugLabel>,
}

pub(crate) fn plan_marks(
    page: &crate::PlannedPrinterPage,
    marks: &ProductionMarks,
    signature: Option<&PlannedSignature>,
    total_signatures: usize,
    total_sheets: usize,
    press_sheet: Size,
    press_margins: Insets,
) -> PlannedMarks {
    let mut planned = PlannedMarks::default();
    if !marks.any() {
        return planned;
    }

    for placement in &page.placements {
        let supplied_offset = match marks.offset {
            MarkOffset::Automatic => {
                let trim = placement.trim_rect;
                let bleed = placement.bleed_rect;
                Length::from_points(
                    [
                        (trim.min.x - bleed.min.x).points(),
                        (bleed.max.x - trim.max.x).points(),
                        (trim.min.y - bleed.min.y).points(),
                        (bleed.max.y - trim.max.y).points(),
                    ]
                    .into_iter()
                    .fold(0.0, f64::max),
                ) + Length::from_mm(1.0)
            }
            MarkOffset::Custom(value) => value,
        };
        if marks.trim {
            draw_edge_marks(
                &mut planned.lines,
                placement.trim_rect,
                cut_edges(placement.edge_roles),
                supplied_offset,
                marks.length,
            );
        }
        if marks.bleed {
            let trim = placement.trim_rect;
            let bleed = placement.bleed_rect;
            let cut = cut_edges(placement.edge_roles);
            draw_edge_marks(
                &mut planned.lines,
                bleed,
                [
                    cut[0] && bleed.max.y > trim.max.y,
                    cut[1] && bleed.min.y < trim.min.y,
                    cut[2] && bleed.min.x < trim.min.x,
                    cut[3] && bleed.max.x > trim.max.x,
                ],
                Length::from_mm(1.0),
                marks.length,
            );
        }
    }

    if marks.fold {
        draw_fold_marks(
            &mut planned.lines,
            &page.fold_lines,
            &page.placements,
            marks.length,
        );
    }
    if marks.registration {
        draw_registration(&mut planned.lines, &page.placements, marks.length);
    }
    if marks.sewing {
        draw_inner_sewing(&mut planned.lines, page, signature);
    }
    if marks.collation {
        draw_outer_spine_collation(&mut planned.filled_rects, page, signature);
    }
    if marks.sheet_slugs {
        draw_sheet_slug(
            &mut planned.slugs,
            page,
            signature,
            total_signatures,
            total_sheets,
            press_sheet,
            press_margins,
        );
    }

    planned
}

fn line(out: &mut Vec<MarkLine>, a: Point, b: Point) {
    out.push(MarkLine { start: a, end: b });
}

fn cut_edges(roles: [crate::EdgeRole; 4]) -> [bool; 4] {
    roles.map(|role| {
        matches!(
            role,
            crate::EdgeRole::TrimCut | crate::EdgeRole::FoldTrim | crate::EdgeRole::Crossover
        )
    })
}

fn draw_edge_marks(
    out: &mut Vec<MarkLine>,
    r: Rect,
    edges: [bool; 4],
    offset: Length,
    length: Length,
) {
    let o = offset.points();
    let l = length.points();
    let (x0, y0, x1, y1) = (
        r.min.x.points(),
        r.min.y.points(),
        r.max.x.points(),
        r.max.y.points(),
    );
    for (enabled, y) in [(edges[1], y0), (edges[0], y1)] {
        if !enabled {
            continue;
        }
        if edges[2] {
            line(
                out,
                Point::new(Length::from_points(x0 - o - l), Length::from_points(y)),
                Point::new(Length::from_points(x0 - o), Length::from_points(y)),
            );
        }
        if edges[3] {
            line(
                out,
                Point::new(Length::from_points(x1 + o), Length::from_points(y)),
                Point::new(Length::from_points(x1 + o + l), Length::from_points(y)),
            );
        }
    }
    for (enabled, x) in [(edges[2], x0), (edges[3], x1)] {
        if !enabled {
            continue;
        }
        if edges[1] {
            line(
                out,
                Point::new(Length::from_points(x), Length::from_points(y0 - o - l)),
                Point::new(Length::from_points(x), Length::from_points(y0 - o)),
            );
        }
        if edges[0] {
            line(
                out,
                Point::new(Length::from_points(x), Length::from_points(y1 + o)),
                Point::new(Length::from_points(x), Length::from_points(y1 + o + l)),
            );
        }
    }
}

fn draw_fold_marks(
    out: &mut Vec<MarkLine>,
    folds: &[(Point, Point)],
    placements: &[PlannedPlacement],
    length: Length,
) {
    let Some(envelope) = placements_bleed_envelope(placements) else {
        return;
    };
    let offset = Length::from_mm(1.0);
    for (a, b) in folds {
        if (a.x - b.x).points().abs() < 0.01 {
            line(
                out,
                Point::new(a.x, envelope.min.y - offset - length),
                Point::new(a.x, envelope.min.y - offset),
            );
            line(
                out,
                Point::new(b.x, envelope.max.y + offset),
                Point::new(b.x, envelope.max.y + offset + length),
            );
        } else {
            line(
                out,
                Point::new(envelope.min.x - offset - length, a.y),
                Point::new(envelope.min.x - offset, a.y),
            );
            line(
                out,
                Point::new(envelope.max.x + offset, b.y),
                Point::new(envelope.max.x + offset + length, b.y),
            );
        }
    }
}

fn draw_registration(out: &mut Vec<MarkLine>, placements: &[PlannedPlacement], length: Length) {
    let Some(envelope) = placements_bleed_envelope(placements) else {
        return;
    };
    let (min_x, max_x) = (envelope.min.x.points(), envelope.max.x.points());
    let (min_y, max_y) = (envelope.min.y.points(), envelope.max.y.points());
    let l = length.points() / 2.0;
    for (x, y) in [
        (f64::midpoint(min_x, max_x), min_y - length.points()),
        (f64::midpoint(min_x, max_x), max_y + length.points()),
    ] {
        line(
            out,
            Point::new(Length::from_points(x - l), Length::from_points(y)),
            Point::new(Length::from_points(x + l), Length::from_points(y)),
        );
        line(
            out,
            Point::new(Length::from_points(x), Length::from_points(y - l)),
            Point::new(Length::from_points(x), Length::from_points(y + l)),
        );
    }
}

/// Locate the retained central spine fold segment `(bottom, top)` on a signature sheet.
fn spine_fold_segment(page: &crate::PlannedPrinterPage) -> Option<(Length, Length, Length)> {
    // Find a cell edge explicitly tagged `EdgeRole::Spine`, which gives the exact
    // vertical spine x-coordinate and leaf height span.
    for placement in &page.placements {
        if placement.edge_roles[2] == crate::EdgeRole::Spine {
            return Some((
                placement.trim_rect.min.x,
                placement.trim_rect.min.y,
                placement.trim_rect.max.y,
            ));
        }
        if placement.edge_roles[3] == crate::EdgeRole::Spine {
            return Some((
                placement.trim_rect.max.x,
                placement.trim_rect.min.y,
                placement.trim_rect.max.y,
            ));
        }
    }
    // Fallback to the central vertical fold line when no placements exist (e.g. prototype).
    let verticals: Vec<_> = page
        .fold_lines
        .iter()
        .filter(|(a, b)| (a.x - b.x).points().abs() < 0.01)
        .collect();
    let &(a, b) = verticals.get(verticals.len() / 2)?;
    Some((a.x, a.y.min(b.y), a.y.max(b.y)))
}

/// Discreet awl-piercing ticks along the inner spine valley of the *innermost*
/// sheet of each signature only (head/tail kettle stitches + 3 sewing stations).
fn draw_inner_sewing(
    out: &mut Vec<MarkLine>,
    page: &crate::PlannedPrinterPage,
    signature: Option<&PlannedSignature>,
) {
    let is_inner_valley = match signature {
        Some(sig) => {
            page.physical_sheet + 1 == sig.physical_sheets.end && page.face == SheetFace::Back
        }
        // Prototype pass (`signature == None`): sewing ticks stay strictly inside the
        // spine fold so they never expand the outer press-sheet reserve.
        None => false,
    };
    if !is_inner_valley {
        return;
    }
    let Some((spine_x, y_min, y_max)) = spine_fold_segment(page) else {
        return;
    };
    let span_pts = (y_max - y_min).points();
    if span_pts <= 0.0 {
        return;
    }
    // Small 1.6 mm crossbar ticks centered on the inner fold line.
    let half_tick = Length::from_mm(0.8);
    let kettle_inset = Length::from_mm(13.0).points().min(span_pts * 0.15);
    let y_kettle_low = y_min.points() + kettle_inset;
    let y_kettle_high = y_max.points() - kettle_inset;
    let stations = [
        y_kettle_low,
        y_kettle_low + (y_kettle_high - y_kettle_low) * 0.25,
        f64::midpoint(y_kettle_low, y_kettle_high),
        y_kettle_low + (y_kettle_high - y_kettle_low) * 0.75,
        y_kettle_high,
    ];
    for y in stations {
        let y_len = Length::from_points(y);
        line(
            out,
            Point::new(spine_x - half_tick, y_len),
            Point::new(spine_x + half_tick, y_len),
        );
    }
}

/// Stepped solid collation block straddling the exterior spine fold on the
/// *outermost* sheet (`SheetFace::Front`) of each signature.
fn draw_outer_spine_collation(
    out: &mut Vec<Rect>,
    page: &crate::PlannedPrinterPage,
    signature: Option<&PlannedSignature>,
) {
    let Some(sig) = signature else {
        return;
    };
    if page.physical_sheet != sig.physical_sheets.start || page.face != SheetFace::Front {
        return;
    }
    let Some((spine_x, y_min, y_max)) = spine_fold_segment(page) else {
        return;
    };
    let span_pts = (y_max - y_min).points();
    let block_h = Length::from_mm(5.0).points();
    let half_w = Length::from_mm(0.9);
    let top_margin = Length::from_mm(12.0).points();
    let usable = (span_pts - 2.0 * top_margin - block_h).max(block_h);
    let steps = ((usable / block_h).floor() as usize).max(1);
    let step_index = sig.index % steps;
    // Step downward from near the head toward the tail across signatures 1..N.
    let top_y = y_max.points() - top_margin - (step_index as f64) * block_h;
    let bottom_y = (top_y - block_h).max(y_min.points());
    out.push(Rect::new(
        Point::new(spine_x - half_w, Length::from_points(bottom_y)),
        Point::new(spine_x + half_w, Length::from_points(top_y)),
    ));
}

/// Optional micro-label in the bottom waste margin outside trim/bleed, emitted
/// only when at least 4 mm of printable waste clearance exists below the grid.
fn draw_sheet_slug(
    out: &mut Vec<SlugLabel>,
    page: &crate::PlannedPrinterPage,
    signature: Option<&PlannedSignature>,
    total_signatures: usize,
    total_sheets: usize,
    press_sheet: Size,
    press_margins: Insets,
) {
    if total_sheets == 0 {
        return;
    }
    let Some(envelope) = placements_bleed_envelope(&page.placements) else {
        return;
    };
    let clearance_bottom = envelope.min.y - press_margins.bottom;
    if clearance_bottom < Length::from_mm(3.5) {
        return;
    }
    let face = match page.face {
        SheetFace::Front => "Front",
        SheetFace::Back => "Back",
    };
    let text = if let Some(sig) = signature {
        let local_sheet = page.physical_sheet - sig.physical_sheets.start + 1;
        let sig_sheets = sig.sheet_count();
        let role = if sig_sheets <= 1 {
            ""
        } else if local_sheet == 1 {
            " (Outer)"
        } else if local_sheet == sig_sheets {
            " (Inner)"
        } else {
            ""
        };
        format!(
            "Sig {}/{}  |  Sheet {}/{}{}  |  Job sheet {}/{} ({})",
            sig.index + 1,
            total_signatures.max(1),
            local_sheet,
            sig_sheets,
            role,
            page.physical_sheet + 1,
            total_sheets,
            face
        )
    } else {
        format!(
            "Sheet {}/{} ({})",
            page.physical_sheet + 1,
            total_sheets,
            face
        )
    };
    let x = envelope
        .min
        .x
        .points()
        .max(press_margins.left.points() + Length::from_mm(2.0).points())
        .min((press_sheet.width - press_margins.right).points());
    let y = (press_margins.bottom + Length::from_mm(1.2)).points();
    out.push(SlugLabel {
        position: Point::new(Length::from_points(x), Length::from_points(y)),
        font_size_pt: 5.5,
        text,
    });
}

fn placements_bleed_envelope(placements: &[PlannedPlacement]) -> Option<Rect> {
    let first = placements.first()?;
    Some(
        placements
            .iter()
            .skip(1)
            .fold(first.bleed_rect, |bounds, p| {
                Rect::from_points(
                    bounds.min.x.points().min(p.bleed_rect.min.x.points()),
                    bounds.min.y.points().min(p.bleed_rect.min.y.points()),
                    bounds.max.x.points().max(p.bleed_rect.max.x.points()),
                    bounds.max.y.points().max(p.bleed_rect.max.y.points()),
                )
            }),
    )
}
