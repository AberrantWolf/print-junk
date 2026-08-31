//! Printer marks are geometry, planned before any PDF emission.
use crate::{MarkOffset, PlannedPlacement, ProductionMarks};
use pdf_units::{Length, Point, Rect};

#[derive(Debug, Clone, Copy)]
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
pub(crate) fn plan_marks(
    page: &crate::PlannedPrinterPage,
    marks: &ProductionMarks,
) -> Vec<MarkLine> {
    if !marks.any() {
        return Vec::new();
    }
    let mut out = Vec::new();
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
                &mut out,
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
                &mut out,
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
        draw_fold_marks(&mut out, &page.fold_lines, &page.placements, marks.length);
    }
    if marks.registration {
        draw_registration(&mut out, &page.placements, marks.length);
    }
    if marks.sewing {
        draw_sewing(&mut out, &page.fold_lines, marks.length);
    }
    if marks.collation {
        draw_collation(&mut out, page, marks.length);
    }

    out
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
    offset: pdf_units::Length,
    length: pdf_units::Length,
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
                Point::new(
                    pdf_units::Length::from_points(x0 - o - l),
                    pdf_units::Length::from_points(y),
                ),
                Point::new(
                    pdf_units::Length::from_points(x0 - o),
                    pdf_units::Length::from_points(y),
                ),
            );
        }
        if edges[3] {
            line(
                out,
                Point::new(
                    pdf_units::Length::from_points(x1 + o),
                    pdf_units::Length::from_points(y),
                ),
                Point::new(
                    pdf_units::Length::from_points(x1 + o + l),
                    pdf_units::Length::from_points(y),
                ),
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
                Point::new(
                    pdf_units::Length::from_points(x),
                    pdf_units::Length::from_points(y0 - o - l),
                ),
                Point::new(
                    pdf_units::Length::from_points(x),
                    pdf_units::Length::from_points(y0 - o),
                ),
            );
        }
        if edges[0] {
            line(
                out,
                Point::new(
                    pdf_units::Length::from_points(x),
                    pdf_units::Length::from_points(y1 + o),
                ),
                Point::new(
                    pdf_units::Length::from_points(x),
                    pdf_units::Length::from_points(y1 + o + l),
                ),
            );
        }
    }
}
fn draw_fold_marks(
    out: &mut Vec<MarkLine>,
    folds: &[(Point, Point)],
    placements: &[PlannedPlacement],
    length: pdf_units::Length,
) {
    let Some(first) = placements.first() else {
        return;
    };
    let envelope = placements
        .iter()
        .skip(1)
        .fold(first.bleed_rect, |bounds, p| {
            Rect::from_points(
                bounds.min.x.points().min(p.bleed_rect.min.x.points()),
                bounds.min.y.points().min(p.bleed_rect.min.y.points()),
                bounds.max.x.points().max(p.bleed_rect.max.x.points()),
                bounds.max.y.points().max(p.bleed_rect.max.y.points()),
            )
        });
    let offset = pdf_units::Length::from_mm(1.0);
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
fn draw_registration(
    out: &mut Vec<MarkLine>,
    placements: &[PlannedPlacement],
    length: pdf_units::Length,
) {
    if placements.is_empty() {
        return;
    }
    let min_x = placements
        .iter()
        .map(|p| p.bleed_rect.min.x.points())
        .fold(f64::INFINITY, f64::min);
    let max_x = placements
        .iter()
        .map(|p| p.bleed_rect.max.x.points())
        .fold(f64::NEG_INFINITY, f64::max);
    let min_y = placements
        .iter()
        .map(|p| p.bleed_rect.min.y.points())
        .fold(f64::INFINITY, f64::min);
    let max_y = placements
        .iter()
        .map(|p| p.bleed_rect.max.y.points())
        .fold(f64::NEG_INFINITY, f64::max);
    let l = length.points() / 2.0;
    for (x, y) in [
        (f64::midpoint(min_x, max_x), min_y - length.points()),
        (f64::midpoint(min_x, max_x), max_y + length.points()),
    ] {
        line(
            out,
            Point::new(
                pdf_units::Length::from_points(x - l),
                pdf_units::Length::from_points(y),
            ),
            Point::new(
                pdf_units::Length::from_points(x + l),
                pdf_units::Length::from_points(y),
            ),
        );
        line(
            out,
            Point::new(
                pdf_units::Length::from_points(x),
                pdf_units::Length::from_points(y - l),
            ),
            Point::new(
                pdf_units::Length::from_points(x),
                pdf_units::Length::from_points(y + l),
            ),
        );
    }
}
fn draw_sewing(out: &mut Vec<MarkLine>, folds: &[(Point, Point)], length: pdf_units::Length) {
    if let Some((a, b)) = folds
        .iter()
        .find(|(a, b)| (a.x - b.x).points().abs() < 0.01)
    {
        for fraction in [0.25, 0.5, 0.75] {
            let y = a.y.points() + (b.y - a.y).points() * fraction;
            line(
                out,
                Point::new(a.x - length * 0.5, pdf_units::Length::from_points(y)),
                Point::new(a.x + length * 0.5, pdf_units::Length::from_points(y)),
            );
        }
    }
}
fn draw_collation(
    out: &mut Vec<MarkLine>,
    page: &crate::PlannedPrinterPage,
    length: pdf_units::Length,
) {
    let Some(p) = page.placements.first() else {
        return;
    };
    let y = p.trim_rect.min.y
        + p.trim_rect.height() * ((page.signature.unwrap_or(0) % 8) as f64 + 0.5) / 8.0;
    line(
        out,
        Point::new(p.trim_rect.min.x - length, y),
        Point::new(p.trim_rect.min.x, y),
    );
}
