//! Authoritative production plan and structural preflight.

use crate::config::{
    BleedRepair, CreepDirection, CreepOptions, OutputPlan, PageAlignment, PageGap, PressMargins,
    ProductionOptions, ScalingPolicy, validate_options,
};
use crate::preflight::{PreflightIssue, PreflightLocation, PreflightSeverity, block, check_bleed};
use crate::statistics::plan_statistics;
use crate::{
    BindingType, PageArrangement, PlannedSignature, PressSheetOrientationMode, Result, Rotation, allocate_signatures,
};
use crate::{PlanStatistics, PlannedSourcePage};
use pdf_geometry::PdfSourceSnapshot;
use pdf_units::{AffineTransform, Insets, Length, Point, Rect, Size};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeRole {
    TrimCut,
    /// A fold used during signature construction that is trimmed open after
    /// binding. Its two finished-page edges need independent trim and bleed.
    FoldTrim,
    Spine,
    Crossover,
}
#[derive(Debug, Clone)]
pub struct PlannedPlacement {
    pub source_page: Option<usize>,
    pub trim_rect: Rect,
    pub bleed_rect: Rect,
    pub clip_rect: Rect,
    pub source_reference_rect: Rect,
    pub source_bleed_rect: Rect,
    pub transform: AffineTransform,
    pub rotation_degrees: i32,
    pub edge_roles: [EdgeRole; 4],
    /// Supplied coverage relative to final trim after the complete transform.
    /// Negative values indicate missing finished-page content (not repairable bleed).
    pub available_bleed: Insets,
    /// Top, bottom, left, and right source edges requiring synthetic repair.
    pub synthetic_bleed_edges: [bool; 4],
    /// Clipped output coverage, including planned repair. Acceptance alone
    /// never increases this value or the supplied coverage above.
    pub effective_bleed: Insets,
    pub scale_percent: (f64, f64),
    pub creep: Length,
}
impl PlannedPlacement {
    pub fn required_bleed(&self) -> Insets {
        Insets {
            top: self.bleed_rect.max.y - self.trim_rect.max.y,
            bottom: self.trim_rect.min.y - self.bleed_rect.min.y,
            left: self.trim_rect.min.x - self.bleed_rect.min.x,
            right: self.bleed_rect.max.x - self.trim_rect.max.x,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SheetFace {
    Front,
    Back,
}
#[derive(Debug, Clone)]
pub struct PlannedPrinterPage {
    pub physical_sheet: usize,
    pub signature: Option<usize>,
    pub face: SheetFace,
    pub placements: Vec<PlannedPlacement>,
    pub fold_lines: Vec<(Point, Point)>,
    pub trim_lines: Vec<(Point, Point)>,
    pub bleed_lines: Vec<(Point, Point)>,
    pub marks: Vec<crate::MarkLine>,
    /// Rigid page-level calibration transform (identity on front faces;
    /// back-face rotation about sheet centre + offset on calibrated backs).
    pub page_transform: AffineTransform,
}
#[derive(Debug, Clone)]
pub struct PlannedPhysicalSheet {
    pub index: usize,
    pub front: usize,
    pub back: Option<usize>,
    pub signature: Option<usize>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputRole {
    Interleaved,
    Fronts,
    Backs,
    Simplex,
}
#[derive(Debug, Clone)]
pub struct PlannedOutput {
    pub role: OutputRole,
    pub printer_pages: Vec<usize>,
    pub filename_suffix: &'static str,
}
#[derive(Debug, Clone)]
pub struct ImpositionPlan {
    pub snapshots: Vec<PdfSourceSnapshot>,
    pub options: ProductionOptions,
    pub sources: Vec<PlannedSourcePage>,
    pub finish_size: Size,
    pub effective_gap: Length,
    pub media_clearance: Insets,
    pub printer_pages: Vec<PlannedPrinterPage>,
    pub physical_sheets: Vec<PlannedPhysicalSheet>,
    pub signatures: Vec<PlannedSignature>,
    pub outputs: Vec<PlannedOutput>,
    pub issues: Vec<PreflightIssue>,
    pub statistics: PlanStatistics,
}
impl ImpositionPlan {
    pub fn has_blocking_errors(&self) -> bool {
        self.issues
            .iter()
            .any(|i| i.severity == PreflightSeverity::Blocking)
    }
}

pub fn analyze_imposition(
    documents: &[PdfSourceSnapshot],
    options: &ProductionOptions,
) -> Result<ImpositionPlan> {
    validate_options(options)?;
    let mut issues = Vec::new();
    let crate::source::SourceAnalysis {
        pages: sources,
        finish_size,
    } = crate::source::analyze_sources(documents, options, &mut issues)?;
    // A folio's only internal boundary is the retained spine fold, so it has no
    // trim-out gap. Quarto and octavo have additional folds that must be cut
    // open after binding; their opposed head/fore-edge trims use the same gap
    // model as adjacent loose pages.
    let uses_trim_out_gap = !options.binding.uses_signatures()
        || !matches!(options.arrangement, PageArrangement::Folio);
    let needed_gap = max_adjacent(options.bleed.required);
    let effective_gap = if uses_trim_out_gap {
        match options.page_gap {
            PageGap::AutomaticDoubleCut => needed_gap,
            PageGap::Custom(g) => {
                if g.points() < needed_gap.points() {
                    issues.push(block(None,&format!("custom page gap {:.2} mm is smaller than the {:.2} mm required for adjacent bleeds; choose single cut to approve overlap",g.mm(),needed_gap.mm())));
                }
                g
            }
            PageGap::SingleCut => Length::ZERO,
        }
    } else {
        Length::ZERO
    };
    if uses_trim_out_gap && options.bleed.crossover > effective_gap * 0.5 {
        issues.push(block(
            None,
            &format!(
                "bleed between pages ({:.2} mm) exceeds half the {:.2} mm page gap",
                options.bleed.crossover.mm(),
                effective_gap.mm()
            ),
        ));
    }
    if options.output == OutputPlan::Simplex && options.binding.uses_signatures() {
        issues.push(block(None,"simplex output is not physically applicable to folded signatures; choose a duplex organization"));
    }
    if !options.binding.uses_signatures() && !matches!(options.creep, CreepOptions::None) {
        issues.push(block(
            None,
            "creep compensation requires nested folded signatures",
        ));
    }
    let resolved_options = matches!(
        options.press_sheet_orientation,
        PressSheetOrientationMode::Automatic
    )
    .then(|| {
        let mut resolved = options.clone();
        resolved.press_sheet = automatic_press_sheet_orientation(
            options.press_sheet,
            finish_size,
            effective_gap,
            options,
        );
        resolved
    });
    let options = resolved_options.as_ref().unwrap_or(options);
    let signatures = if options.binding.uses_signatures() {
        allocate_signatures(
            sources.len(),
            options.arrangement.pages_per_sheet(),
            options.signatures,
            options.creep,
        )?
    } else {
        Vec::new()
    };
    if matches!(options.creep, CreepOptions::ManualTotal {total, ..} if total > Length::ZERO)
        && signatures.iter().any(|s| s.sheet_count() == 1)
    {
        issues.push(PreflightIssue {
            locations: Vec::new(),
            severity: PreflightSeverity::Warning,
            page: None,
            message: "single-sheet signatures have no nesting; their manual creep is zero".into(),
        });
    }
    if options.press_margins_need_review {
        issues.push(block(None, "review migrated press margins: these now exclude artwork, bleed, and marks from the non-printable area"));
    }
    let (printer_pages, physical_sheets, blank_pages, media_clearance) = plan_sheets(
        &sources,
        finish_size,
        effective_gap,
        options,
        &signatures,
        &mut issues,
    );
    for placement in printer_pages
        .iter()
        .flat_map(|printer_page| &printer_page.placements)
    {
        let Some(source_index) = placement.source_page else {
            continue;
        };
        let required = placement.required_bleed();
        if [
            placement.available_bleed.top,
            placement.available_bleed.bottom,
            placement.available_bleed.left,
            placement.available_bleed.right,
        ]
        .iter()
        .any(|inset| inset.points() < -0.001)
        {
            issues.push(block(Some(source_index + 1), "transformed source does not cover the finished trim; change scale/alignment/creep or supply complete artwork (bleed acceptance cannot waive this)"));
        }
        check_bleed(
            source_index + 1,
            placement.available_bleed,
            required,
            options,
            &mut issues,
        );
    }
    let outputs = plan_outputs(options.output, &printer_pages);
    let maximum_creep = signatures
        .iter()
        .map(|s| s.total_creep)
        .fold(Length::ZERO, |a, b| if a > b { a } else { b });
    let statistics = plan_statistics(
        &sources,
        &printer_pages,
        &physical_sheets,
        blank_pages,
        options
            .binding
            .uses_signatures()
            .then_some(signatures.len()),
        maximum_creep,
    );
    for issue in &mut issues {
        if let Some(page) = issue
            .page
            .and_then(|page| sources.get(page - 1).map(|source| (page, source)))
        {
            issue.locations.push(PreflightLocation {
                document: documents[page.1.document_index].identity().clone(),
                document_index: page.1.document_index,
                local_page: page.1.geometry.page_number,
                job_page: page.0,
            });
        }
    }
    Ok(ImpositionPlan {
        snapshots: documents.to_vec(),
        options: options.clone(),
        sources,
        finish_size,
        effective_gap,
        media_clearance,
        printer_pages,
        physical_sheets,
        signatures,
        outputs,
        issues,
        statistics,
    })
}

fn max_adjacent(i: Insets) -> Length {
    Length::from_points((i.left + i.right).points().max((i.top + i.bottom).points()))
}
/// Physical spacing between finished-page cells in an imposed grid.
///
/// Loose pages use the selected gap at every internal boundary. A signature
/// keeps its central vertical boundary closed as the spine, while every other
/// internal fold receives a trim-out gap. The fold itself is centered in that
/// gap so the two finished trim edges register after folding.
#[derive(Debug, Clone)]
struct GridGeometry {
    column_gaps: Vec<Length>,
    row_gaps: Vec<Length>,
}

impl GridGeometry {
    fn new(cols: usize, rows: usize, gap: Length, folded: bool) -> Self {
        let column_gaps = (1..cols)
            .map(|boundary| {
                if folded && boundary == cols / 2 {
                    Length::ZERO
                } else {
                    gap
                }
            })
            .collect();
        Self {
            column_gaps,
            row_gaps: vec![gap; rows.saturating_sub(1)],
        }
    }

    fn width(&self, finish: Size) -> Length {
        finish.width * (self.column_gaps.len() + 1) as f64
            + self
                .column_gaps
                .iter()
                .copied()
                .fold(Length::ZERO, |total, gap| total + gap)
    }

    fn height(&self, finish: Size) -> Length {
        finish.height * (self.row_gaps.len() + 1) as f64
            + self
                .row_gaps
                .iter()
                .copied()
                .fold(Length::ZERO, |total, gap| total + gap)
    }

    fn column_x(&self, origin: Length, finish: Size, column: usize) -> Length {
        origin
            + finish.width * column as f64
            + self.column_gaps[..column]
                .iter()
                .copied()
                .fold(Length::ZERO, |total, gap| total + gap)
    }

    fn row_y(&self, origin: Length, finish: Size, row: usize) -> Length {
        origin
            + finish.height * row as f64
            + self.row_gaps[..row]
                .iter()
                .copied()
                .fold(Length::ZERO, |total, gap| total + gap)
    }

    fn column_fold_x(&self, origin: Length, finish: Size, boundary: usize) -> Length {
        self.column_x(origin, finish, boundary - 1)
            + finish.width
            + self.column_gaps[boundary - 1] * 0.5
    }

    fn row_fold_y(&self, origin: Length, finish: Size, boundary: usize) -> Length {
        self.row_y(origin, finish, boundary - 1) + finish.height + self.row_gaps[boundary - 1] * 0.5
    }
}

/// Orient the selected press-sheet dimensions to best match the physical grid
/// produced by the finished page size and arrangement. The comparison includes
/// loose-page gaps or signature trim-out gaps and the current production
/// envelope. Ties preserve the stored orientation.
fn automatic_press_sheet_orientation(
    sheet: Size,
    finish: Size,
    gap: Length,
    options: &ProductionOptions,
) -> Size {
    let folded = options.binding.uses_signatures();
    let (cols, rows) = if folded {
        options.arrangement.grid_dimensions()
    } else {
        (2, 1)
    };
    let grid = GridGeometry::new(cols, rows, gap, folded);
    let fit = |sheet: Size| {
        let mut candidate = options.clone();
        candidate.press_sheet = sheet;
        let reserve = reserve(&candidate, finish, gap);
        ((sheet.width - reserve.left - reserve.right).points() / grid.width(finish).points()).min(
            (sheet.height - reserve.top - reserve.bottom).points() / grid.height(finish).points(),
        )
    };
    let stored_fit = fit(sheet);
    let swapped_fit = fit(Size::new(sheet.height, sheet.width));
    if swapped_fit > stored_fit {
        Size::new(sheet.height, sheet.width)
    } else {
        sheet
    }
}

fn plan_sheets(
    sources: &[PlannedSourcePage],
    finish: Size,
    gap: Length,
    o: &ProductionOptions,
    signatures: &[PlannedSignature],
    issues: &mut Vec<PreflightIssue>,
) -> (
    Vec<PlannedPrinterPage>,
    Vec<PlannedPhysicalSheet>,
    usize,
    Insets,
) {
    let count = sources.len();
    let folded = o.binding.uses_signatures();
    let capacity = if folded {
        o.arrangement.pages_per_sheet()
    } else if o.output == OutputPlan::Simplex {
        2
    } else {
        4
    };
    let padded = if folded {
        signatures
            .iter()
            .map(PlannedSignature::sheet_count)
            .sum::<usize>()
            * capacity
    } else {
        count.div_ceil(capacity) * capacity
    };
    let sheet_count = padded / capacity;
    let (cols, rows) = if folded {
        o.arrangement.grid_dimensions()
    } else {
        (2, 1)
    };
    let grid = GridGeometry::new(cols, rows, gap, folded);
    let width = grid.width(finish);
    let height = grid.height(finish);
    let reserve = reserve(o, finish, gap);
    if width + reserve.left + reserve.right > o.press_sheet.width
        || height + reserve.top + reserve.bottom > o.press_sheet.height
    {
        issues.push(block(None,&format!("layout plus bleed/mark envelope ({:.2} × {:.2} mm) does not fit the {:.2} × {:.2} mm press sheet",(width+reserve.left+reserve.right).mm(),(height+reserve.top+reserve.bottom).mm(),o.press_sheet.width.mm(),o.press_sheet.height.mm())));
    }
    let ox = reserve.left + (o.press_sheet.width - width - reserve.left - reserve.right) / 2.0;
    let oy = reserve.bottom + (o.press_sheet.height - height - reserve.bottom - reserve.top) / 2.0;
    let media_clearance = Insets {
        top: o.press_sheet.height - (oy + height + reserve.top),
        bottom: oy - reserve.bottom,
        left: ox - reserve.left,
        right: o.press_sheet.width - (ox + width + reserve.right),
    };
    let mut pages = Vec::new();
    let mut sheets = Vec::new();
    for sheet in 0..sheet_count {
        let signature = signatures
            .iter()
            .find(|s| s.physical_sheets.contains(&sheet));
        let (a, b) = if folded {
            signature_indices(sheet, signature.expect("allocated folded sheet"), o)
        } else if o.output == OutputPlan::Simplex {
            simplex_indices(sheet, count)
        } else {
            loose_indices(sheet, count, o)
        };
        let front = pages.len();
        pages.push(make_face(
            sheet,
            SheetFace::Front,
            &a,
            cols,
            rows,
            ox,
            oy,
            finish,
            &grid,
            o,
            sources,
            signature,
        ));
        let back = if o.output == OutputPlan::Simplex {
            None
        } else {
            let n = pages.len();
            let mut back_page = make_face(
                sheet,
                SheetFace::Back,
                &b,
                cols,
                rows,
                ox,
                oy,
                finish,
                &grid,
                o,
                sources,
                signature,
            );
            back_page.page_transform = o.duplex_calibration.back_page_transform(o.press_sheet);
            if sheet == 0 && !o.duplex_calibration.is_zero() {
                let sheet_rect = Rect::from_origin_size(Point::default(), o.press_sheet);
                let tx = back_page.page_transform;
                let out_of_bounds = back_page
                    .placements
                    .iter()
                    .map(|p| tx.transform_rect(p.clip_rect))
                    .chain(
                        back_page
                            .marks
                            .iter()
                            .map(|m| tx.transform_rect(m.bounds(o.marks.weight))),
                    )
                    .any(|rect| !sheet_rect.contains(rect));
                if out_of_bounds {
                    issues.push(PreflightIssue {
                        locations: Vec::new(),
                        severity: PreflightSeverity::Warning,
                        page: None,
                        message: format!(
                            "back-side duplex calibration ({:+.2}, {:+.2} mm, {:+.2}°) shifts back-face content or marks outside the press sheet",
                            o.duplex_calibration.back_offset_x.mm(),
                            o.duplex_calibration.back_offset_y.mm(),
                            o.duplex_calibration.back_rotation_deg,
                        ),
                    });
                }
            }
            pages.push(back_page);
            Some(n)
        };
        sheets.push(PlannedPhysicalSheet {
            index: sheet,
            front,
            back,
            signature: signature.map(|s| s.index),
        });
    }
    (pages, sheets, padded - count, media_clearance)
}
fn signature_indices(
    sheet: usize,
    signature: &PlannedSignature,
    o: &ProductionOptions,
) -> (Vec<Option<usize>>, Vec<Option<usize>>) {
    let sheet_index = sheet - signature.physical_sheets.start;
    let pages_per_sheet = o.arrangement.pages_per_sheet();
    let half = pages_per_sheet / 2;
    let signature_start = signature.source_pages.start;
    let remap: Vec<_> = (0..pages_per_sheet)
        .map(|index| {
            if index < half {
                sheet_index * half + index
            } else {
                signature.sheet_count() * pages_per_sheet - (sheet_index + 1) * half
                    + (index - half)
            }
        })
        .collect();
    let front: Vec<usize> = match o.arrangement {
        PageArrangement::Folio => vec![3, 0],
        PageArrangement::Quarto => vec![0, 7, 3, 4],
        PageArrangement::Octavo => vec![0, 15, 12, 3, 7, 8, 11, 4],
    };
    let (cols, rows) = o.arrangement.grid_dimensions();
    let back = duplex_back_order(&front, cols, rows, o);
    let map = |order: Vec<usize>| {
        order
            .into_iter()
            .map(|index| {
                let absolute = signature_start + remap[index];
                (absolute < signature.source_pages.end).then_some(absolute)
            })
            .collect()
    };
    (map(front), map(back))
}
fn loose_indices(
    sheet: usize,
    total: usize,
    options: &ProductionOptions,
) -> (Vec<Option<usize>>, Vec<Option<usize>>) {
    let s = sheet * 4;
    let g = |i| (i < total).then_some(i);
    let front_order = vec![s, s + 2];
    let back_order = duplex_back_order(&front_order, 2, 1, options);
    (
        front_order.into_iter().map(g).collect(),
        back_order.into_iter().map(g).collect(),
    )
}

/// Put the opposite side of each leaf in the slot reached by the selected
/// physical duplex flip. Source page indices are zero-based, so toggling the
/// low bit maps an odd-numbered recto to its even-numbered verso and vice versa.
fn duplex_back_order(
    front: &[usize],
    cols: usize,
    rows: usize,
    options: &ProductionOptions,
) -> Vec<usize> {
    let mut back = vec![0; front.len()];
    for (front_slot, source_page) in front.iter().copied().enumerate() {
        let back_slot = duplex_partner_slot(front_slot, cols, rows, options);
        back[back_slot] = source_page ^ 1;
    }
    back
}

/// Locate the same patch of paper when the sheet is turned around the chosen
/// edge. A long-edge flip mirrors columns on portrait stock and rows on
/// landscape stock; a short-edge flip does the opposite.
fn duplex_partner_slot(
    slot: usize,
    cols: usize,
    rows: usize,
    options: &ProductionOptions,
) -> usize {
    let row = slot / cols;
    let col = slot % cols;
    let mirror_columns = options.duplex_flip.mirrors_horizontally(options.press_sheet);
    if mirror_columns {
        row * cols + (cols - 1 - col)
    } else {
        (rows - 1 - row) * cols + col
    }
}
fn simplex_indices(sheet: usize, total: usize) -> (Vec<Option<usize>>, Vec<Option<usize>>) {
    let start = sheet * 2;
    let page = |index| (index < total).then_some(index);
    (vec![page(start), page(start + 1)], Vec::new())
}
fn make_face(
    sheet: usize,
    face: SheetFace,
    indices: &[Option<usize>],
    cols: usize,
    rows: usize,
    ox: Length,
    oy: Length,
    finish: Size,
    grid: &GridGeometry,
    o: &ProductionOptions,
    sources: &[PlannedSourcePage],
    signature: Option<&PlannedSignature>,
) -> PlannedPrinterPage {
    let mut placements = Vec::new();
    let mut trims = Vec::new();
    let mut bleeds = Vec::new();
    for (i, source) in indices.iter().enumerate() {
        let col = i % cols;
        let row = rows - 1 - i / cols;
        let x = grid.column_x(ox, finish, col);
        let y = grid.row_y(oy, finish, row);
        let trim = Rect::from_origin_size(Point::new(x, y), finish);
        let roles = edge_roles(col, row, cols, rows, o);
        let req = logical_bleed(o.bleed.required, roles, o.bleed.crossover);
        let bleed = Rect::from_points(
            (x - req.left).points(),
            (y - req.bottom).points(),
            (x + finish.width + req.right).points(),
            (y + finish.height + req.top).points(),
        );
        let scale_to_bleed = matches!(
            o.scaling,
            ScalingPolicy::FitBleed | ScalingPolicy::FillBleed
        );
        let target = if scale_to_bleed { bleed } else { trim };
        let source_page = source.and_then(|index| sources.get(index));
        let source_reference_rect =
            source_page.map_or(Rect::from_origin_size(Point::default(), finish), |source| {
                if scale_to_bleed {
                    source.bleed_rect
                } else {
                    source.finish_rect
                }
            });
        let source_bleed_rect =
            source_page.map_or(source_reference_rect, |source| source.bleed_rect);
        let imposed_rotation = signature_slot_rotation(i, face, cols, rows, o);
        let rotation = o.source_rotation.then(imposed_rotation);
        let mut source_size = source_reference_rect.size();
        if matches!(rotation, Rotation::Clockwise90 | Rotation::Clockwise270) {
            source_size = Size::new(source_size.height, source_size.width);
        }
        let (mut transform, scale) =
            placement_transform(source_size, target, o.scaling, o.alignment);
        let creep = placement_creep(sheet, roles, o, signature);
        let creep_sign = if roles[2] == EdgeRole::Spine {
            1.0
        } else if roles[3] == EdgeRole::Spine {
            -1.0
        } else {
            0.0
        };
        // This is the complete normalized-source-to-sheet transform. Consumers
        // must not rebuild normalization, rotation, alignment or creep.
        transform = AffineTransform::translate(
            -source_reference_rect.min.x.points(),
            -source_reference_rect.min.y.points(),
        )
        .then(AffineTransform::quarter_turn_clockwise(
            (rotation.degrees() / 90) as u8,
            source_reference_rect.size(),
        ))
        .then(transform)
        .then(AffineTransform::translate(creep.points() * creep_sign, 0.0));
        let coverage = transform.transform_rect(source_bleed_rect);
        let available = Insets {
            top: coverage.max.y - trim.max.y,
            bottom: trim.min.y - coverage.min.y,
            left: trim.min.x - coverage.min.x,
            right: coverage.max.x - trim.max.x,
        };
        let synthetic_bleed_edges = [
            available.top < req.top,
            available.bottom < req.bottom,
            available.left < req.left,
            available.right < req.right,
        ]
        .map(|short| short && o.bleed.repair != BleedRepair::None);
        let effective = |available: Length, required: Length, repaired| {
            if repaired {
                required
            } else {
                Length::from_points(available.points().max(0.0).min(required.points()))
            }
        };
        let effective_bleed = Insets {
            top: effective(available.top, req.top, synthetic_bleed_edges[0]),
            bottom: effective(available.bottom, req.bottom, synthetic_bleed_edges[1]),
            left: effective(available.left, req.left, synthetic_bleed_edges[2]),
            right: effective(available.right, req.right, synthetic_bleed_edges[3]),
        };
        placements.push(PlannedPlacement {
            source_page: *source,
            trim_rect: trim,
            bleed_rect: bleed,
            clip_rect: bleed,
            source_reference_rect,
            source_bleed_rect,
            transform,
            rotation_degrees: rotation.degrees(),
            edge_roles: roles,
            available_bleed: available,
            synthetic_bleed_edges,
            effective_bleed,
            scale_percent: scale,
            creep,
        });
        trims.extend(finishing_lines(trim, roles, [true; 4]));
        bleeds.extend(finishing_lines(
            bleed,
            roles,
            [
                req.top > Length::ZERO,
                req.bottom > Length::ZERO,
                req.left > Length::ZERO,
                req.right > Length::ZERO,
            ],
        ));
    }
    let fold_lines = planned_fold_lines(
        ox,
        oy,
        finish,
        grid,
        cols,
        rows,
        o.binding.uses_signatures(),
    );
    let mut page = PlannedPrinterPage {
        physical_sheet: sheet,
        signature: signature.map(|s| s.index),
        face,
        placements,
        fold_lines,
        trim_lines: trims,
        bleed_lines: bleeds,
        marks: Vec::new(),
        page_transform: AffineTransform::IDENTITY,
    };
    page.marks = crate::marks::plan_marks(&page, &o.marks);
    page
}

/// Apply the head-to-head orientation required by cross-folded signatures.
/// Back slots inherit the orientation of the registered front slot so both
/// faces of every leaf align after the selected duplex flip.
fn signature_slot_rotation(
    slot: usize,
    face: SheetFace,
    cols: usize,
    rows: usize,
    options: &ProductionOptions,
) -> Rotation {
    if !options.binding.uses_signatures() || rows == 1 {
        return Rotation::None;
    }
    let registered_front_slot = match face {
        SheetFace::Front => slot,
        SheetFace::Back => duplex_partner_slot(slot, cols, rows, options),
    };
    if registered_front_slot / cols == 0 {
        Rotation::Clockwise180
    } else {
        Rotation::None
    }
}

fn edge_roles(
    col: usize,
    row: usize,
    cols: usize,
    rows: usize,
    o: &ProductionOptions,
) -> [EdgeRole; 4] {
    if !o.binding.uses_signatures() {
        if o.binding == BindingType::LoosePerfect && o.bleed.crossover > Length::ZERO {
            return [
                EdgeRole::TrimCut,
                EdgeRole::TrimCut,
                if col == 1 {
                    EdgeRole::Crossover
                } else {
                    EdgeRole::TrimCut
                },
                if col == 0 {
                    EdgeRole::Crossover
                } else {
                    EdgeRole::TrimCut
                },
            ];
        }
        return [EdgeRole::TrimCut; 4];
    }
    let mid = cols / 2;
    [
        if row + 1 < rows {
            EdgeRole::FoldTrim
        } else {
            EdgeRole::TrimCut
        },
        if row > 0 {
            EdgeRole::FoldTrim
        } else {
            EdgeRole::TrimCut
        },
        if col == mid {
            EdgeRole::Spine
        } else if col > 0 {
            EdgeRole::FoldTrim
        } else {
            EdgeRole::TrimCut
        },
        if col + 1 == mid {
            EdgeRole::Spine
        } else if col + 1 < cols {
            EdgeRole::FoldTrim
        } else {
            EdgeRole::TrimCut
        },
    ]
}

fn placement_creep(
    sheet: usize,
    roles: [EdgeRole; 4],
    o: &ProductionOptions,
    signature: Option<&PlannedSignature>,
) -> Length {
    let Some(signature) = signature else {
        return Length::ZERO;
    };
    if !roles.contains(&EdgeRole::Spine) {
        return Length::ZERO;
    }
    let spread_creep = signature.spread_creep(sheet);
    let direction = match o.creep {
        CreepOptions::ManualTotal { direction, .. }
        | CreepOptions::CaliperEstimate { direction, .. } => direction,
        CreepOptions::None => return Length::ZERO,
    };
    spread_creep
        * 0.5
        * if direction == CreepDirection::In {
            1.0
        } else {
            -1.0
        }
}

fn planned_fold_lines(
    ox: Length,
    oy: Length,
    finish: Size,
    grid: &GridGeometry,
    cols: usize,
    rows: usize,
    folded: bool,
) -> Vec<(Point, Point)> {
    if !folded {
        return Vec::new();
    }
    let width = grid.width(finish);
    let height = grid.height(finish);
    let mut lines = Vec::new();
    for col in 1..cols {
        let x = grid.column_fold_x(ox, finish, col);
        lines.push((Point::new(x, oy), Point::new(x, oy + height)));
    }
    for row in 1..rows {
        let y = grid.row_fold_y(oy, finish, row);
        lines.push((Point::new(ox, y), Point::new(ox + width, y)));
    }
    lines
}
fn logical_bleed(i: Insets, r: [EdgeRole; 4], cross: Length) -> Insets {
    let f = |v, role| match role {
        EdgeRole::Spine => Length::ZERO,
        EdgeRole::FoldTrim | EdgeRole::TrimCut => v,
        EdgeRole::Crossover => cross,
    };
    Insets {
        top: f(i.top, r[0]),
        bottom: f(i.bottom, r[1]),
        left: f(i.left, r[2]),
        right: f(i.right, r[3]),
    }
}
fn placement_transform(
    source: Size,
    target: Rect,
    p: ScalingPolicy,
    a: PageAlignment,
) -> (AffineTransform, (f64, f64)) {
    let (sw, sh) = (source.width.points(), source.height.points());
    let (tw, th) = (target.width().points(), target.height().points());
    let (sx, sy) = match p {
        ScalingPolicy::ActualSize => (1.0, 1.0),
        ScalingPolicy::FitFinish | ScalingPolicy::FitBleed => {
            let s = (tw / sw).min(th / sh);
            (s, s)
        }
        ScalingPolicy::FillFinish | ScalingPolicy::FillBleed => {
            let s = (tw / sw).max(th / sh);
            (s, s)
        }
        ScalingPolicy::Custom {
            x_percent,
            y_percent,
        } => (x_percent / 100.0, y_percent / 100.0),
    };
    let ax = match a {
        PageAlignment::TopLeft | PageAlignment::Left | PageAlignment::BottomLeft => 0.0,
        PageAlignment::Top | PageAlignment::Center | PageAlignment::Bottom => 0.5,
        _ => 1.0,
    };
    let ay = match a {
        PageAlignment::BottomLeft | PageAlignment::Bottom | PageAlignment::BottomRight => 0.0,
        PageAlignment::Left | PageAlignment::Center | PageAlignment::Right => 0.5,
        _ => 1.0,
    };
    (
        AffineTransform::scale(sx, sy).then(AffineTransform::translate(
            target.min.x.points() + (tw - sw * sx) * ax,
            target.min.y.points() + (th - sh * sy) * ay,
        )),
        (sx * 100.0, sy * 100.0),
    )
}
fn finishing_lines(r: Rect, roles: [EdgeRole; 4], enabled: [bool; 4]) -> Vec<(Point, Point)> {
    let bl = r.min;
    let br = Point::new(r.max.x, r.min.y);
    let tr = r.max;
    let tl = Point::new(r.min.x, r.max.y);
    let cut = |index| {
        enabled[index]
            && matches!(
                roles[index],
                EdgeRole::TrimCut | EdgeRole::FoldTrim | EdgeRole::Crossover
            )
    };
    let mut lines = Vec::new();
    if cut(0) {
        lines.push((tl, tr));
    }
    if cut(1) {
        lines.push((bl, br));
    }
    if cut(2) {
        lines.push((bl, tl));
    }
    if cut(3) {
        lines.push((br, tr));
    }
    lines
}
fn reserve(o: &ProductionOptions, finish: Size, gap: Length) -> Insets {
    let mut margins = match o.press_margins {
        PressMargins::Manual(i) => i,
        PressMargins::Automatic => Insets::uniform(Length::ZERO),
    };
    let folded = o.binding.uses_signatures();
    let (cols, rows) = if folded {
        o.arrangement.grid_dimensions()
    } else {
        (2, 1)
    };
    let grid = GridGeometry::new(cols, rows, gap, folded);
    // A geometry-only prototype uses the same placement and mark planner as
    // actual output. No estimates of mark length/offset are maintained here.
    let page = make_face(
        0,
        SheetFace::Front,
        &vec![None; cols * rows],
        cols,
        rows,
        Length::ZERO,
        Length::ZERO,
        finish,
        &grid,
        o,
        &[],
        None,
    );
    let mut envelope = Rect::from_origin_size(
        Point::default(),
        Size::new(grid.width(finish), grid.height(finish)),
    );
    for rect in page
        .placements
        .iter()
        .map(|p| p.clip_rect)
        .chain(page.marks.iter().map(|mark| mark.bounds(o.marks.weight)))
    {
        envelope = Rect::from_points(
            envelope.min.x.points().min(rect.min.x.points()),
            envelope.min.y.points().min(rect.min.y.points()),
            envelope.max.x.points().max(rect.max.x.points()),
            envelope.max.y.points().max(rect.max.y.points()),
        );
    }
    margins.left = margins.left - envelope.min.x;
    margins.right = margins.right + envelope.max.x - grid.width(finish);
    margins.bottom = margins.bottom - envelope.min.y;
    margins.top = margins.top + envelope.max.y - grid.height(finish);
    // The same physical patch must be printable from both faces. Intersect
    // the printable area with its reflection about the selected duplex axis.
    if o.output != OutputPlan::Simplex {
        let columns = o.duplex_flip.mirrors_horizontally(o.press_sheet);
        if columns {
            let clearance = if margins.left > margins.right {
                margins.left
            } else {
                margins.right
            };
            margins.left = clearance;
            margins.right = clearance;
        } else {
            let clearance = if margins.top > margins.bottom {
                margins.top
            } else {
                margins.bottom
            };
            margins.top = clearance;
            margins.bottom = clearance;
        }
    }
    margins
}
fn plan_outputs(k: OutputPlan, p: &[PlannedPrinterPage]) -> Vec<PlannedOutput> {
    let filtered = |face| {
        p.iter()
            .enumerate()
            .filter_map(|(i, p)| (p.face == face).then_some(i))
            .collect()
    };
    match k {
        OutputPlan::DuplexInterleaved => vec![PlannedOutput {
            role: OutputRole::Interleaved,
            printer_pages: (0..p.len()).collect(),
            filename_suffix: "",
        }],
        OutputPlan::SeparateFrontBack => vec![
            PlannedOutput {
                role: OutputRole::Fronts,
                printer_pages: filtered(SheetFace::Front),
                filename_suffix: "-fronts",
            },
            PlannedOutput {
                role: OutputRole::Backs,
                printer_pages: filtered(SheetFace::Back),
                filename_suffix: "-backs",
            },
        ],
        OutputPlan::Simplex => vec![PlannedOutput {
            role: OutputRole::Simplex,
            printer_pages: (0..p.len()).collect(),
            filename_suffix: "",
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FlipAxis;
    use crate::{FinishSizeBasis, ImposeError, SignatureOptions};
    use crate::{ImpositionJobOptions, group_preflight_issues, summarize_pages};
    use lopdf::{Document, Object, dictionary};
    fn analyze_imposition(
        documents: &[Document],
        options: &ProductionOptions,
    ) -> Result<ImpositionPlan> {
        let snapshots = documents
            .iter()
            .enumerate()
            .map(|(index, doc)| {
                PdfSourceSnapshot::from_document(
                    crate::SourceIdentity::Generated(format!("test-{index}")),
                    doc.clone(),
                )
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        super::analyze_imposition(&snapshots, options)
    }
    fn doc(trim: bool, bleed: f64) -> Document {
        let mut d = Document::with_version("1.7");
        let pages = d.new_object_id();
        let mut p = dictionary! {"Type"=>"Page","Parent"=>pages,"MediaBox"=>vec![Object::Integer(0),Object::Integer(0),Object::Integer(200),Object::Integer(300)]};
        if trim {
            p.set(
                "TrimBox",
                vec![
                    Object::Real(bleed as f32),
                    Object::Real(bleed as f32),
                    Object::Real((200.0 - bleed) as f32),
                    Object::Real((300.0 - bleed) as f32),
                ],
            );
        }
        let id = d.add_object(p);
        d.objects.insert(
            pages,
            Object::Dictionary(
                dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(id)],"Count"=>1},
            ),
        );
        let catalog = d.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
        d.trailer.set("Root", catalog);
        d
    }
    #[test]
    fn missing_trim_blocks() {
        let p = analyze_imposition(&[doc(false, 0.0)], &ProductionOptions::default()).unwrap();
        assert!(p.has_blocking_errors());
    }

    #[test]
    fn malformed_text_maps_block_print_output() {
        let mut source = doc(true, 10.0);
        let oversized = "0041".repeat(pdf_geometry::MAX_REASONABLE_TOUNICODE_MAPPING_BYTES / 2 + 1);
        let cmap = format!("1 beginbfchar\n<0001> <{oversized}>\nendbfchar\n");
        let cmap_id = source.add_object(lopdf::Stream::new(
            lopdf::Dictionary::new(),
            cmap.into_bytes(),
        ));
        source.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "ToUnicode" => cmap_id,
        });
        let options = ProductionOptions {
            press_sheet: Size::from_mm(500.0, 500.0),
            ..ProductionOptions::default()
        };

        let plan = analyze_imposition(&[source], &options).unwrap();

        assert!(plan.has_blocking_errors());
        assert!(
            plan.issues
                .iter()
                .any(|issue| issue.message.contains("malformed PDF text map"))
        );
    }

    #[test]
    fn large_preflight_groups_do_not_dump_every_page_number() {
        let issues = (1..=30)
            .step_by(2)
            .map(|page| PreflightIssue {
                locations: Vec::new(),
                severity: PreflightSeverity::Warning,
                page: Some(page),
                message: "outside bleed will be repaired".into(),
            })
            .collect::<Vec<_>>();

        let grouped = group_preflight_issues(&issues);

        assert_eq!(grouped.len(), 1);
        assert_eq!(
            grouped[0].message,
            "15 pages (1–29): outside bleed will be repaired"
        );
    }

    #[test]
    fn statistics_consolidate_identical_source_bleed() {
        let mut options = ProductionOptions {
            finish_size: FinishSizeBasis::MediaBoxOverride,
            ..ProductionOptions::default()
        };
        options.bleed.repair = BleedRepair::VectorMirror;
        options.bleed.accept_insufficient = true;
        let documents = (0..30).map(|_| doc(false, 0.0)).collect::<Vec<_>>();

        let plan = analyze_imposition(&documents, &options).unwrap();

        assert_eq!(plan.statistics.source_bleed.len(), 1);
        assert_eq!(
            plan.statistics.source_bleed[0].pages,
            (1..=30).collect::<Vec<_>>()
        );
        assert_eq!(plan.statistics.synthetic_bleed_pages, 30);
        assert_eq!(plan.statistics.synthetic_bleed_edges, 90);
        assert_eq!(
            summarize_pages(&(1..=30).collect::<Vec<_>>(), 30),
            "All 30 pages"
        );
    }
    #[test]
    fn explicit_trim_with_bleed_passes() {
        let o = ProductionOptions {
            press_sheet: Size::from_mm(500.0, 500.0),
            ..ProductionOptions::default()
        };
        let p = analyze_imposition(&[doc(true, 10.0)], &o).unwrap();
        assert!(!p.has_blocking_errors(), "{:?}", p.issues);
    }

    #[test]
    fn accepted_shortfalls_remain_visible_and_repair_only_changes_effective_bleed() {
        let mut options = ProductionOptions {
            press_sheet: Size::from_mm(500.0, 500.0),
            ..ProductionOptions::default()
        };
        options.bleed.accept_insufficient = true;
        let accepted = analyze_imposition(&[doc(true, 0.0)], &options).unwrap();
        assert!(!accepted.has_blocking_errors(), "{:?}", accepted.issues);
        for group in &accepted.statistics.output_bleed {
            assert_eq!(group.supplied, Insets::uniform(Length::ZERO));
            assert_eq!(group.effective, Insets::uniform(Length::ZERO));
            assert_eq!(group.synthetic_edges, [false; 4]);
            assert!(group.required.top > Length::ZERO);
        }
        options.bleed.repair = BleedRepair::VectorMirror;
        let repaired = analyze_imposition(&[doc(true, 0.0)], &options).unwrap();
        assert!(!repaired.has_blocking_errors(), "{:?}", repaired.issues);
        for group in &repaired.statistics.output_bleed {
            assert_eq!(group.supplied, Insets::uniform(Length::ZERO));
            for (actual, required) in [
                (group.effective.top, group.required.top),
                (group.effective.bottom, group.required.bottom),
                (group.effective.left, group.required.left),
                (group.effective.right, group.required.right),
            ] {
                assert!((actual.points() - required.points()).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn sufficient_supplied_bleed_is_preserved_without_synthetic_repair() {
        let mut o = ProductionOptions {
            press_sheet: Size::from_mm(500.0, 500.0),
            ..ProductionOptions::default()
        };
        o.bleed.repair = BleedRepair::VectorMirror;
        let plan = analyze_imposition(&[doc(true, 10.0)], &o).unwrap();
        let placement = plan.printer_pages[0]
            .placements
            .iter()
            .find(|placement| placement.source_page.is_some())
            .unwrap();
        assert_eq!(placement.clip_rect, placement.bleed_rect);
        assert_eq!(placement.synthetic_bleed_edges, [false; 4]);
        assert!(
            placement
                .source_bleed_rect
                .contains(placement.source_reference_rect)
        );
    }

    #[test]
    fn bleed_preflight_uses_the_planned_output_scale() {
        let options = ProductionOptions {
            press_sheet: Size::from_mm(500.0, 500.0),
            scaling: ScalingPolicy::Custom {
                x_percent: 50.0,
                y_percent: 50.0,
            },
            ..ProductionOptions::default()
        };
        let plan = analyze_imposition(&[doc(true, 10.0)], &options).unwrap();
        assert!(plan.has_blocking_errors());
        assert!(
            plan.issues
                .iter()
                .any(|issue| issue.message.contains("bleed is"))
        );
    }
    #[test]
    fn loose_leaves_have_mirrored_backs() {
        let mut o = ProductionOptions {
            finish_size: FinishSizeBasis::MediaBoxOverride,
            binding: BindingType::LoosePerfect,
            press_sheet: Size::from_mm(500.0, 500.0),
            ..ProductionOptions::default()
        };
        o.bleed.accept_insufficient = true;
        let docs = [
            doc(false, 0.0),
            doc(false, 0.0),
            doc(false, 0.0),
            doc(false, 0.0),
        ];
        let p = analyze_imposition(&docs, &o).unwrap();
        assert_eq!(
            p.printer_pages[0]
                .placements
                .iter()
                .map(|x| x.source_page)
                .collect::<Vec<_>>(),
            vec![Some(0), Some(2)]
        );
        assert_eq!(
            p.printer_pages[1]
                .placements
                .iter()
                .map(|x| x.source_page)
                .collect::<Vec<_>>(),
            vec![Some(3), Some(1)]
        );
    }

    #[test]
    fn loose_simplex_places_every_source_page_in_sequence() {
        let mut options = ProductionOptions {
            finish_size: FinishSizeBasis::MediaBoxOverride,
            binding: BindingType::LoosePerfect,
            output: OutputPlan::Simplex,
            press_sheet: Size::from_mm(500.0, 500.0),
            ..ProductionOptions::default()
        };
        options.bleed.accept_insufficient = true;
        let documents = (0..5).map(|_| doc(false, 0.0)).collect::<Vec<_>>();
        let plan = analyze_imposition(&documents, &options).unwrap();
        let pages = plan
            .printer_pages
            .iter()
            .flat_map(|page| &page.placements)
            .filter_map(|placement| placement.source_page)
            .collect::<Vec<_>>();
        assert_eq!(pages, vec![0, 1, 2, 3, 4]);
        assert_eq!(plan.statistics.physical_sheets, 3);
        assert_eq!(plan.statistics.printer_pages, 3);
    }

    #[cfg(feature = "serde")]
    #[tokio::test]
    async fn standalone_legacy_config_has_actionable_version_error() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), br#"{"input_files":[]}"#).unwrap();
        let error = ImpositionJobOptions::load(file.path())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("legacy imposition configuration"));
        assert!(error.contains("finished size and bleed"));
    }

    #[test]
    fn automatic_gap_is_sum_of_adjacent_three_mm_bleeds() {
        let o = ProductionOptions {
            arrangement: PageArrangement::Quarto,
            press_sheet: Size::from_mm(500.0, 500.0),
            ..ProductionOptions::default()
        };
        let p = analyze_imposition(&[doc(true, 10.0)], &o).unwrap();
        assert!((p.effective_gap.mm() - 6.0).abs() < 0.001);
    }

    #[test]
    fn undersized_custom_gap_blocks_but_single_cut_is_explicit() {
        let mut o = ProductionOptions {
            finish_size: FinishSizeBasis::MediaBoxOverride,
            binding: BindingType::LoosePerfect,
            press_sheet: Size::from_mm(500.0, 500.0),
            ..ProductionOptions::default()
        };
        o.bleed.accept_insufficient = true;
        o.page_gap = PageGap::Custom(Length::from_mm(2.0));
        let blocked = analyze_imposition(&[doc(false, 0.0)], &o).unwrap();
        assert!(blocked.has_blocking_errors());
        o.page_gap = PageGap::SingleCut;
        let accepted = analyze_imposition(&[doc(false, 0.0)], &o).unwrap();
        assert!(
            !accepted
                .issues
                .iter()
                .any(|issue| issue.message.contains("custom page gap"))
        );
    }

    #[test]
    fn separate_front_back_is_real_output_accounting() {
        let mut o = ProductionOptions {
            finish_size: FinishSizeBasis::MediaBoxOverride,
            binding: BindingType::LoosePerfect,
            output: OutputPlan::SeparateFrontBack,
            press_sheet: Size::from_mm(500.0, 500.0),
            ..ProductionOptions::default()
        };
        o.bleed.accept_insufficient = true;
        let docs = [
            doc(false, 0.0),
            doc(false, 0.0),
            doc(false, 0.0),
            doc(false, 0.0),
        ];
        let plan = analyze_imposition(&docs, &o).unwrap();
        assert_eq!(plan.outputs.len(), 2);
        assert_eq!(plan.outputs[0].printer_pages.len(), 1);
        assert_eq!(plan.outputs[1].printer_pages.len(), 1);
        assert_eq!(plan.statistics.physical_sheets, 1);
    }

    #[test]
    fn manual_total_creep_moves_each_page_half_by_nesting_depth() {
        let mut o = ProductionOptions {
            press_sheet: Size::from_mm(500.0, 500.0),
            signatures: SignatureOptions {
                maximum_sheets: 3,
                ..SignatureOptions::default()
            },
            creep: CreepOptions::ManualTotal {
                total: Length::from_mm(1.2),
                direction: CreepDirection::In,
            },
            ..ProductionOptions::default()
        };
        o.bleed.accept_insufficient = true;
        let documents = (0..12).map(|_| doc(true, 10.0)).collect::<Vec<_>>();
        let plan = analyze_imposition(&documents, &o).unwrap();
        let inner = &plan.printer_pages[4];
        assert!(
            inner
                .placements
                .iter()
                .all(|placement| (placement.creep.mm() - 0.6).abs() < 0.001)
        );
        assert!((plan.statistics.maximum_creep.mm() - 1.2).abs() < 0.001);
    }

    #[test]
    fn signature_arrangements_separate_trim_open_folds_from_the_spine() {
        for binding in [
            BindingType::SaddleStitch,
            BindingType::SewnCase,
            BindingType::GatheredPerfect,
        ] {
            for (arrangement, expected_trim_lines) in [
                (PageArrangement::Folio, 6),
                (PageArrangement::Quarto, 12),
                (PageArrangement::Octavo, 28),
            ] {
                let options = ProductionOptions {
                    binding,
                    arrangement,
                    press_sheet: Size::from_mm(700.0, 700.0),
                    press_sheet_orientation: PressSheetOrientationMode::Manual,
                    ..ProductionOptions::default()
                };
                let page_count = arrangement.pages_per_sheet();
                let documents = (0..page_count).map(|_| doc(true, 10.0)).collect::<Vec<_>>();
                let plan = analyze_imposition(&documents, &options).unwrap();
                let page = &plan.printer_pages[0];
                let (cols, rows) = arrangement.grid_dimensions();
                let expected_gap = if arrangement == PageArrangement::Folio {
                    Length::ZERO
                } else {
                    Length::from_mm(6.0)
                };

                assert!((plan.effective_gap - expected_gap).points().abs() < 0.01);
                assert_eq!(page.fold_lines.len(), cols - 1 + rows - 1);
                assert_eq!(page.trim_lines.len(), expected_trim_lines);

                let placement_at =
                    |column: usize, row: usize| &page.placements[(rows - 1 - row) * cols + column];
                for boundary in 1..cols {
                    let left = placement_at(boundary - 1, 0);
                    let right = placement_at(boundary, 0);
                    let gap = right.trim_rect.min.x - left.trim_rect.max.x;
                    let expected_role = if boundary == cols / 2 {
                        EdgeRole::Spine
                    } else {
                        EdgeRole::FoldTrim
                    };
                    let expected_boundary_gap = if expected_role == EdgeRole::Spine {
                        Length::ZERO
                    } else {
                        expected_gap
                    };
                    assert!((gap - expected_boundary_gap).points().abs() < 0.01);
                    assert_eq!(left.edge_roles[3], expected_role);
                    assert_eq!(right.edge_roles[2], expected_role);
                    let fold_x = page.fold_lines[boundary - 1].0.x;
                    let trim_midpoint = (left.trim_rect.max.x + right.trim_rect.min.x) * 0.5;
                    assert!((fold_x - trim_midpoint).points().abs() < 0.01);
                }
                for boundary in 1..rows {
                    let lower = placement_at(0, boundary - 1);
                    let upper = placement_at(0, boundary);
                    let gap = upper.trim_rect.min.y - lower.trim_rect.max.y;
                    assert!((gap - expected_gap).points().abs() < 0.01);
                    assert_eq!(lower.edge_roles[0], EdgeRole::FoldTrim);
                    assert_eq!(upper.edge_roles[1], EdgeRole::FoldTrim);
                    let fold_y = page.fold_lines[cols - 1 + boundary - 1].0.y;
                    let trim_midpoint = (lower.trim_rect.max.y + upper.trim_rect.min.y) * 0.5;
                    assert!((fold_y - trim_midpoint).points().abs() < 0.01);
                }

                for placement in &page.placements {
                    for (index, role) in placement.edge_roles.iter().enumerate() {
                        let trim = placement.trim_rect;
                        let bleed = placement.bleed_rect;
                        let inset = match index {
                            0 => bleed.max.y - trim.max.y,
                            1 => trim.min.y - bleed.min.y,
                            2 => trim.min.x - bleed.min.x,
                            _ => bleed.max.x - trim.max.x,
                        };
                        if *role == EdgeRole::Spine {
                            assert!(inset.points().abs() < 0.01);
                        } else if *role == EdgeRole::FoldTrim {
                            assert!((inset - Length::from_mm(3.0)).points().abs() < 0.01);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn explicit_single_cut_collapses_signature_trim_out_but_keeps_cut_roles() {
        let options = ProductionOptions {
            arrangement: PageArrangement::Quarto,
            page_gap: PageGap::SingleCut,
            press_sheet: Size::from_mm(500.0, 500.0),
            press_sheet_orientation: PressSheetOrientationMode::Manual,
            ..ProductionOptions::default()
        };
        let documents = (0..8).map(|_| doc(true, 10.0)).collect::<Vec<_>>();
        let plan = analyze_imposition(&documents, &options).unwrap();
        let page = &plan.printer_pages[0];

        assert_eq!(plan.effective_gap, Length::ZERO);
        assert_eq!(page.placements[0].edge_roles[1], EdgeRole::FoldTrim);
        assert_eq!(page.placements[2].edge_roles[0], EdgeRole::FoldTrim);
        assert_eq!(
            page.placements[0].trim_rect.min.y,
            page.placements[2].trim_rect.max.y
        );
    }

    #[test]
    fn rejects_non_finite_custom_scale() {
        let options = ProductionOptions {
            scaling: ScalingPolicy::Custom {
                x_percent: f64::NAN,
                y_percent: 100.0,
            },
            ..ProductionOptions::default()
        };
        assert!(matches!(
            analyze_imposition(&[doc(true, 10.0)], &options),
            Err(ImposeError::Config(_))
        ));
    }

    #[test]
    fn all_scaling_policies_produce_expected_proportions() {
        let source = Size::new(Length::from_points(100.0), Length::from_points(200.0));
        let target = Rect::from_points(0.0, 0.0, 300.0, 300.0);
        let (_, fit) = placement_transform(
            source,
            target,
            ScalingPolicy::FitFinish,
            PageAlignment::Center,
        );
        let (_, fill) = placement_transform(
            source,
            target,
            ScalingPolicy::FillFinish,
            PageAlignment::Center,
        );
        let (_, custom) = placement_transform(
            source,
            target,
            ScalingPolicy::Custom {
                x_percent: 80.0,
                y_percent: 120.0,
            },
            PageAlignment::Center,
        );
        assert_eq!(fit, (150.0, 150.0));
        assert_eq!(fill, (300.0, 300.0));
        assert_eq!(custom, (80.0, 120.0));
    }

    #[test]
    fn signature_backs_follow_the_global_duplex_axis() {
        let mut options = ProductionOptions {
            arrangement: PageArrangement::Quarto,
            signatures: SignatureOptions {
                maximum_sheets: 1,
                ..SignatureOptions::default()
            },
            duplex_flip: FlipAxis::LongEdge,
            press_sheet: Size::from_mm(329.0, 483.0),
            press_sheet_orientation: PressSheetOrientationMode::Manual,
            ..ProductionOptions::default()
        };
        let (_, long_back) = signature_indices(
            0,
            &allocate_signatures(
                8,
                options.arrangement.pages_per_sheet(),
                options.signatures,
                options.creep,
            )
            .unwrap()[0],
            &options,
        );
        options.duplex_flip = FlipAxis::ShortEdge;
        let (_, short_back) = signature_indices(
            0,
            &allocate_signatures(
                8,
                options.arrangement.pages_per_sheet(),
                options.signatures,
                options.creep,
            )
            .unwrap()[0],
            &options,
        );
        assert_eq!(long_back, vec![Some(6), Some(1), Some(5), Some(2)]);
        assert_eq!(short_back, vec![Some(2), Some(5), Some(1), Some(6)]);
    }

    #[test]
    fn quarto_is_head_to_head_and_keeps_rectos_on_the_spine() {
        let options = ProductionOptions {
            arrangement: PageArrangement::Quarto,
            signatures: SignatureOptions {
                maximum_sheets: 1,
                ..SignatureOptions::default()
            },
            press_sheet: Size::from_mm(329.0, 483.0),
            press_sheet_orientation: PressSheetOrientationMode::Manual,
            ..ProductionOptions::default()
        };
        let (front, back) = signature_indices(
            0,
            &allocate_signatures(
                8,
                options.arrangement.pages_per_sheet(),
                options.signatures,
                options.creep,
            )
            .unwrap()[0],
            &options,
        );
        assert_eq!(front, vec![Some(0), Some(7), Some(3), Some(4)]);
        assert_eq!(back, vec![Some(6), Some(1), Some(5), Some(2)]);
        assert_eq!(
            signature_rotations(&front, SheetFace::Front, &options),
            vec![180, 180, 0, 0],
            "outer forme must be head-to-head"
        );
        assert_eq!(
            signature_rotations(&back, SheetFace::Back, &options),
            vec![180, 180, 0, 0],
            "registered leaf pairs must have matching orientation"
        );

        let documents = (0..8).map(|_| doc(true, 10.0)).collect::<Vec<_>>();
        let mut planned_options = options;
        planned_options.press_sheet = Size::from_mm(500.0, 500.0);
        let plan = analyze_imposition(&documents, &planned_options).unwrap();
        assert_eq!(
            plan.printer_pages[0]
                .placements
                .iter()
                .map(|placement| placement.rotation_degrees)
                .collect::<Vec<_>>(),
            vec![180, 180, 0, 0]
        );
        assert_eq!(
            plan.printer_pages[1]
                .placements
                .iter()
                .map(|placement| placement.rotation_degrees)
                .collect::<Vec<_>>(),
            vec![180, 180, 0, 0]
        );
    }

    #[test]
    fn every_signature_leaf_pair_registers_for_both_duplex_flips() {
        for (arrangement, press_sheet) in [
            (PageArrangement::Folio, Size::from_mm(483.0, 329.0)),
            (PageArrangement::Quarto, Size::from_mm(329.0, 483.0)),
            (PageArrangement::Octavo, Size::from_mm(483.0, 329.0)),
        ] {
            for duplex_flip in [FlipAxis::LongEdge, FlipAxis::ShortEdge] {
                let options = ProductionOptions {
                    arrangement,
                    duplex_flip,
                    press_sheet,
                    press_sheet_orientation: PressSheetOrientationMode::Manual,
                    signatures: SignatureOptions {
                        maximum_sheets: 2,
                        ..SignatureOptions::default()
                    },
                    ..ProductionOptions::default()
                };
                let total = arrangement.pages_per_sheet() * options.signatures.maximum_sheets;
                for sheet in 0..options.signatures.maximum_sheets {
                    assert_registered_leaf_pairs(sheet, total, &options);
                }
            }
        }
    }

    #[test]
    fn auto_oriented_quarto_registers_page_two_behind_page_one() {
        let options = ProductionOptions {
            arrangement: PageArrangement::Quarto,
            press_sheet: Size::from_mm(640.0, 450.0),
            press_sheet_orientation: PressSheetOrientationMode::Automatic,
            duplex_flip: FlipAxis::LongEdge,
            ..ProductionOptions::default()
        };
        let documents = (0..8).map(|_| doc(true, 10.0)).collect::<Vec<_>>();

        let plan = analyze_imposition(&documents, &options).unwrap();
        let front = &plan.printer_pages[0].placements;
        let back = &plan.printer_pages[1].placements;

        assert!(plan.options.press_sheet.height > plan.options.press_sheet.width);
        assert_eq!(front[0].source_page, Some(0));
        assert_eq!(back[1].source_page, Some(1));
        assert_eq!(front[0].rotation_degrees, back[1].rotation_degrees);
    }

    #[test]
    fn loose_leaf_pairs_register_on_portrait_and_landscape_stock() {
        for press_sheet in [Size::from_mm(329.0, 483.0), Size::from_mm(483.0, 329.0)] {
            for duplex_flip in [FlipAxis::LongEdge, FlipAxis::ShortEdge] {
                let options = ProductionOptions {
                    binding: BindingType::LoosePerfect,
                    press_sheet,
                    press_sheet_orientation: PressSheetOrientationMode::Manual,
                    duplex_flip,
                    ..ProductionOptions::default()
                };
                let (front, back) = loose_indices(0, 4, &options);
                for (front_slot, source_page) in front.iter().copied().enumerate() {
                    let back_slot = duplex_partner_slot(front_slot, 2, 1, &options);
                    assert_eq!(back[back_slot], source_page.map(|page| page ^ 1));
                }
            }
        }
    }

    #[test]
    fn automatic_press_sheet_orientation_follows_the_imposed_grid() {
        let sheet = Size::from_mm(329.0, 483.0);
        let finish = Size::from_mm(148.0, 210.0);
        let mut options = ProductionOptions {
            press_sheet: sheet,
            press_sheet_orientation: PressSheetOrientationMode::Automatic,
            ..ProductionOptions::default()
        };

        options.arrangement = PageArrangement::Folio;
        assert_eq!(
            automatic_press_sheet_orientation(sheet, finish, Length::ZERO, &options),
            Size::from_mm(483.0, 329.0),
            "two portrait pages side by side need a landscape Folio sheet"
        );

        options.arrangement = PageArrangement::Quarto;
        assert_eq!(
            automatic_press_sheet_orientation(sheet, finish, Length::ZERO, &options),
            Size::from_mm(329.0, 483.0),
            "a two-by-two portrait-page grid needs a portrait Quarto sheet"
        );

        options.arrangement = PageArrangement::Octavo;
        assert_eq!(
            automatic_press_sheet_orientation(sheet, finish, Length::ZERO, &options),
            Size::from_mm(483.0, 329.0),
            "a four-by-two portrait-page grid needs a landscape Octavo sheet"
        );
    }

    #[test]
    fn manual_press_sheet_orientation_is_preserved() {
        let sheet = Size::from_mm(329.0, 483.0);
        let mut options = ProductionOptions {
            finish_size: FinishSizeBasis::MediaBoxOverride,
            press_sheet: sheet,
            press_sheet_orientation: PressSheetOrientationMode::Manual,
            arrangement: PageArrangement::Folio,
            ..ProductionOptions::default()
        };
        options.bleed.accept_insufficient = true;

        let plan = analyze_imposition(&[doc(false, 0.0)], &options).unwrap();

        assert_eq!(plan.options.press_sheet, sheet);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn legacy_options_preserve_their_stored_press_sheet_orientation() {
        let mut value = serde_json::to_value(ProductionOptions::default()).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .remove("press_sheet_orientation");

        let restored: ProductionOptions = serde_json::from_value(value).unwrap();

        assert_eq!(
            restored.press_sheet_orientation,
            PressSheetOrientationMode::Manual
        );
    }

    #[test]
    fn standard_octavo_map_matches_the_physical_dummy_signature() {
        let options = ProductionOptions {
            arrangement: PageArrangement::Octavo,
            signatures: SignatureOptions {
                maximum_sheets: 1,
                ..SignatureOptions::default()
            },
            press_sheet: Size::from_mm(483.0, 329.0),
            press_sheet_orientation: PressSheetOrientationMode::Manual,
            ..ProductionOptions::default()
        };
        let (front, back) = signature_indices(
            0,
            &allocate_signatures(
                16,
                options.arrangement.pages_per_sheet(),
                options.signatures,
                options.creep,
            )
            .unwrap()[0],
            &options,
        );
        assert_eq!(
            front,
            vec![
                Some(0),
                Some(15),
                Some(12),
                Some(3),
                Some(7),
                Some(8),
                Some(11),
                Some(4)
            ]
        );
        assert_eq!(
            back,
            vec![
                Some(6),
                Some(9),
                Some(10),
                Some(5),
                Some(1),
                Some(14),
                Some(13),
                Some(2)
            ]
        );
        assert_eq!(
            signature_rotations(&front, SheetFace::Front, &options),
            vec![180, 180, 180, 180, 0, 0, 0, 0]
        );
        assert_eq!(
            signature_rotations(&back, SheetFace::Back, &options),
            vec![0, 0, 0, 0, 180, 180, 180, 180]
        );
    }

    fn signature_rotations(
        indices: &[Option<usize>],
        face: SheetFace,
        options: &ProductionOptions,
    ) -> Vec<i32> {
        let (cols, rows) = options.arrangement.grid_dimensions();
        indices
            .iter()
            .enumerate()
            .map(|(slot, _)| signature_slot_rotation(slot, face, cols, rows, options).degrees())
            .collect()
    }

    fn assert_registered_leaf_pairs(sheet: usize, total: usize, options: &ProductionOptions) {
        let (front, back) = signature_indices(
            sheet,
            &allocate_signatures(
                total,
                options.arrangement.pages_per_sheet(),
                options.signatures,
                options.creep,
            )
            .unwrap()[0],
            options,
        );
        let (cols, rows) = options.arrangement.grid_dimensions();
        for (front_slot, source_page) in front.iter().copied().enumerate() {
            let back_slot = duplex_partner_slot(front_slot, cols, rows, options);
            assert_eq!(back[back_slot], source_page.map(|page| page ^ 1));
            assert_eq!(
                signature_slot_rotation(front_slot, SheetFace::Front, cols, rows, options,),
                signature_slot_rotation(back_slot, SheetFace::Back, cols, rows, options),
                "front slot {front_slot} and back slot {back_slot} must align"
            );
        }
    }

    #[test]
    fn rejects_non_finite_geometry_options() {
        let options = ProductionOptions {
            page_gap: PageGap::Custom(Length::from_points(f64::NAN)),
            ..ProductionOptions::default()
        };
        assert!(matches!(
            analyze_imposition(&[doc(true, 10.0)], &options),
            Err(ImposeError::Config(_))
        ));
    }

    #[test]
    fn duplex_calibration_transforms_back_face_only() {
        let calibrated_options = ProductionOptions {
            duplex_calibration: crate::DuplexCalibration::from_mm_and_deg(2.0, -1.5, -0.5),
            ..ProductionOptions::default()
        };
        let source = doc(true, 10.0);
        let plan = analyze_imposition(std::slice::from_ref(&source), &calibrated_options).unwrap();

        // Front face stays identity.
        assert_eq!(plan.printer_pages[0].page_transform, AffineTransform::IDENTITY);

        // Back face carries the rigid rotation + offset transform.
        let expected = calibrated_options
            .duplex_calibration
            .back_page_transform(plan.options.press_sheet);
        assert_eq!(plan.printer_pages[1].page_transform, expected);
        assert_ne!(plan.printer_pages[1].page_transform, AffineTransform::IDENTITY);
    }
}
