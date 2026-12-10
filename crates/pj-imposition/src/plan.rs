//! Authoritative production plan, sheet-to-page auto-sizing solver, and structural preflight.

use crate::config::{
    BleedRepair, CreepDirection, CreepOptions, ExportScope, FinishSizeBasis, OutputPlan,
    PageAlignment, PageGap, PressMargins, ProductionOptions, ScalingPolicy, SourcePageSpec,
    validate_options,
};
use crate::marks::SlugLabel;
use crate::preflight::{
    AssumedSetting, PreflightFix, PreflightIssue, PreflightLocation, PreflightSeverity, block,
    block_with_fixes, check_bleed, warn_with_fixes,
};
use crate::statistics::plan_statistics;
use crate::{
    BindingDirection, BindingType, FlatArrangement, ImposeError, PageArrangement, PlanStatistics,
    PlannedSignature, PlannedSourcePage, PressSheetOrientationMode, Result, Rotation,
    SignatureOptions, SignaturePolicy, allocate_signatures,
};
use pj_geometry::PdfSourceSnapshot;
use pj_units::{AffineTransform, Insets, Length, PaperSize, PaperStockPreset, Point, Rect, Size};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeRole {
    TrimCut,
    /// A fold used during signature construction that is trimmed open after
    /// binding. Its two finished-page edges need independent trim and bleed.
    FoldTrim,
    Spine,
    Crossover,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpineSide {
    None,
    Left,
    Right,
}

#[derive(Debug, Clone)]
pub struct PlannedPlacement {
    /// Index into `ImpositionPlan::sources` (`None` for blank padding or flyleaves).
    pub source_page: Option<usize>,
    /// Zero-based logical page index in the assembled book block (`0` = Book Page 1).
    pub book_page: Option<usize>,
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
    /// Clipped output coverage, including planned repair.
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
    /// Solid filled bindery marks (e.g. outer-spine stepped collation blocks).
    pub filled_marks: Vec<Rect>,
    /// Micro identification slugs placed strictly in outside waste clearance.
    pub slug_labels: Vec<SlugLabel>,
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
    pub assumptions: Vec<AssumedSetting>,
    pub statistics: PlanStatistics,
}

impl ImpositionPlan {
    pub fn has_blocking_errors(&self) -> bool {
        self.issues
            .iter()
            .any(|i| i.severity == PreflightSeverity::Blocking)
    }
}

/// Derive the exact maximum finished book-page size `(resolved_sheet, finish_size)`
/// that fits on `options.press_sheet` after accounting for non-printable margins
/// (including duplex-flip reflection), arrangement grid, fold trim-out / cut gaps,
/// cut-edge bleed, and all enabled printer marks.
///
/// Reused by both `pj-imposition` (`FinishSizeBasis::FitSheet`) and `pj-typesetting`
/// (to typeset text natively at 100% font size for a target sheet and folding format).
pub fn solve_sheet_cell_size(
    options: &ProductionOptions,
    source_aspect: Option<f64>,
    preserve_aspect: bool,
) -> Result<(Size, Size)> {
    validate_options(options)?;
    let (cols, rows) = grid_dimensions_for(options);
    let folded = options.binding.uses_signatures();
    let uses_gap = uses_internal_gap(options);
    let required_bleed = if options.bleed.auto_detect {
        Insets::uniform(Length::ZERO)
    } else {
        options.bleed.required
    };
    let mut working = options.clone();
    working.bleed.auto_detect = false;
    working.bleed.required = required_bleed;
    let needed_gap = max_adjacent(required_bleed);
    let effective_gap = if uses_gap {
        match working.page_gap {
            PageGap::AutomaticDoubleCut => needed_gap,
            PageGap::Custom(g) => g,
            PageGap::SingleCut => Length::ZERO,
        }
    } else {
        Length::ZERO
    };

    solve_sheet_cell_internal(
        &working,
        cols,
        rows,
        folded,
        effective_gap,
        source_aspect,
        preserve_aspect,
    )
}

fn solve_sheet_cell_internal(
    options: &ProductionOptions,
    cols: usize,
    rows: usize,
    folded: bool,
    effective_gap: Length,
    source_aspect: Option<f64>,
    preserve_aspect: bool,
) -> Result<(Size, Size)> {
    let mut candidates = vec![options.press_sheet];
    if options.press_sheet_orientation == PressSheetOrientationMode::Automatic
        && (options.press_sheet.width.points() - options.press_sheet.height.points()).abs() > 0.01
    {
        candidates.push(Size::new(
            options.press_sheet.height,
            options.press_sheet.width,
        ));
    }

    let grid = GridGeometry::new(cols, rows, effective_gap, folded);
    let col_gap_sum = grid
        .column_gaps
        .iter()
        .copied()
        .fold(Length::ZERO, |a, b| a + b);
    let row_gap_sum = grid
        .row_gaps
        .iter()
        .copied()
        .fold(Length::ZERO, |a, b| a + b);

    let mut best: Option<(f64, Size, Size)> = None;
    let safety_pts = 0.02;

    for sheet in candidates {
        let mut candidate_opts = options.clone();
        candidate_opts.press_sheet = sheet;
        let guess = Size::new(
            Length::from_points(((sheet.width - col_gap_sum).points() / cols as f64).max(10.0)),
            Length::from_points(((sheet.height - row_gap_sum).points() / rows as f64).max(10.0)),
        );
        let res1 = reserve(&candidate_opts, guess, effective_gap);
        let raw_w1 = (sheet.width - res1.left - res1.right - col_gap_sum).points() / cols as f64;
        let raw_h1 = (sheet.height - res1.top - res1.bottom - row_gap_sum).points() / rows as f64;
        if raw_w1 <= 1.0 || raw_h1 <= 1.0 {
            continue;
        }
        let refined_guess = Size::new(Length::from_points(raw_w1), Length::from_points(raw_h1));
        let res2 = reserve(&candidate_opts, refined_guess, effective_gap);
        let cell_w = ((sheet.width - res2.left - res2.right - col_gap_sum).points() / cols as f64)
            - safety_pts;
        let cell_h = ((sheet.height - res2.top - res2.bottom - row_gap_sum).points() / rows as f64)
            - safety_pts;
        if cell_w <= 1.0 || cell_h <= 1.0 {
            continue;
        }

        let gutter_pts = options.spine_gutter.points().min(cell_w * 0.45);
        let (finish_w_pts, finish_h_pts, content_area) = match (preserve_aspect, source_aspect) {
            (true, Some(aspect)) if aspect.is_finite() && aspect > 0.0 => {
                let avail_content_w = (cell_w - gutter_pts).max(1.0);
                let avail_content_h = cell_h;
                let h_from_w = avail_content_w / aspect;
                let (cw, ch) = if h_from_w <= avail_content_h {
                    (avail_content_w, h_from_w)
                } else {
                    (avail_content_h * aspect, avail_content_h)
                };
                (cw + gutter_pts, ch, cw * ch)
            }
            (_, Some(aspect)) if aspect.is_finite() && aspect > 0.0 => {
                let avail_content_w = (cell_w - gutter_pts).max(1.0);
                let s = (avail_content_w / aspect).min(cell_h);
                let placed_area = (s * aspect) * s;
                (cell_w, cell_h, placed_area)
            }
            _ => (cell_w, cell_h, (cell_w - gutter_pts).max(1.0) * cell_h),
        };

        let finish = Size::new(
            Length::from_points(finish_w_pts),
            Length::from_points(finish_h_pts),
        );
        if best.is_none_or(|(best_area, _, _)| content_area > best_area + 0.01) {
            best = Some((content_area, sheet, finish));
        }
    }

    best.map(|(_, sheet, finish)| (sheet, finish))
        .ok_or_else(|| {
            ImposeError::Config(
                "press sheet is too small to fit the selected margins, bleed, gaps, and marks"
                    .into(),
            )
        })
}

/// Inspect newly loaded source PDFs and gently adapt `options` when `FinishSizeBasis::Auto`
/// at `100%` would overflow the destination press sheet (e.g. dropping an A4 PDF onto
/// an A4 printer profile), switching automatically to `FitSheet` booklet scaling.
pub fn apply_smart_load_defaults(
    documents: &[PdfSourceSnapshot],
    specs: &[SourcePageSpec],
    options: &mut ProductionOptions,
) {
    if documents.is_empty() || options.finish_size != FinishSizeBasis::Auto {
        return;
    }
    if let Ok(plan) = analyze_imposition_with_specs(documents, specs, options) {
        let overflows_sheet = plan
            .issues
            .iter()
            .any(|i| i.message.contains("does not fit the"));
        if overflows_sheet {
            options.finish_size = FinishSizeBasis::FitSheet {
                preserve_aspect: true,
            };
            options.scaling = ScalingPolicy::FitFinish;
        }
    }
}

pub fn analyze_imposition_job(
    documents: &[PdfSourceSnapshot],
    job: &crate::ImpositionJobOptions,
) -> Result<ImpositionPlan> {
    analyze_imposition_with_specs(documents, &job.source_specs, &job.production)
}

pub fn analyze_imposition(
    documents: &[PdfSourceSnapshot],
    options: &ProductionOptions,
) -> Result<ImpositionPlan> {
    analyze_imposition_with_specs(documents, &[], options)
}

pub fn analyze_imposition_with_specs(
    documents: &[PdfSourceSnapshot],
    specs: &[SourcePageSpec],
    options: &ProductionOptions,
) -> Result<ImpositionPlan> {
    validate_options(options)?;
    let mut issues = Vec::new();
    let crate::source::SourceAnalysis {
        pages: sources,
        book_sequence,
        base_finish_size,
        resolved_required_bleed,
        mut assumptions,
    } = crate::source::analyze_sources(documents, specs, options, &mut issues)?;

    let mut effective_options = options.clone();
    effective_options.bleed.auto_detect = false;
    effective_options.bleed.required = resolved_required_bleed;

    let uses_trim_out_gap = uses_internal_gap(&effective_options);
    let needed_gap = max_adjacent(effective_options.bleed.required);
    let effective_gap = if uses_trim_out_gap {
        match effective_options.page_gap {
            PageGap::AutomaticDoubleCut => needed_gap,
            PageGap::Custom(g) => {
                if g.points() + 0.01 < needed_gap.points() {
                    issues.push(block(
                        None,
                        &format!(
                            "custom page gap {:.2} mm is smaller than the {:.2} mm required for adjacent bleeds; choose single cut to approve overlap",
                            g.mm(),
                            needed_gap.mm()
                        ),
                    ));
                }
                g
            }
            PageGap::SingleCut => Length::ZERO,
        }
    } else {
        Length::ZERO
    };

    if uses_trim_out_gap && effective_options.bleed.crossover > effective_gap * 0.5 {
        issues.push(block(
            None,
            &format!(
                "bleed between pages ({:.2} mm) exceeds half the {:.2} mm page gap",
                effective_options.bleed.crossover.mm(),
                effective_gap.mm()
            ),
        ));
    }
    if effective_options.output == OutputPlan::Simplex
        && effective_options.binding.uses_signatures()
    {
        issues.push(block(
            None,
            "simplex output is not physically applicable to folded signatures; choose a duplex organization",
        ));
    }
    if !effective_options.binding.uses_signatures()
        && !matches!(effective_options.creep, CreepOptions::None)
    {
        issues.push(block(
            None,
            "creep compensation requires nested folded signatures",
        ));
    }

    let (cols, rows) = grid_dimensions_for(&effective_options);
    let folded = effective_options.binding.uses_signatures();

    let finish_size = if let FinishSizeBasis::FitSheet { preserve_aspect } =
        effective_options.finish_size
    {
        let aspect = (base_finish_size.height.points() > 0.0)
            .then(|| base_finish_size.width.points() / base_finish_size.height.points());
        match solve_sheet_cell_internal(
            &effective_options,
            cols,
            rows,
            folded,
            effective_gap,
            aspect,
            preserve_aspect,
        ) {
            Ok((resolved_sheet, derived_finish)) => {
                effective_options.press_sheet = resolved_sheet;
                if effective_options.scaling == ScalingPolicy::ActualSize {
                    effective_options.scaling = ScalingPolicy::FitFinish;
                }
                assumptions.push(AssumedSetting {
                        summary: format!(
                            "Auto-sized trim {:.1} × {:.1} mm on {:.0} × {:.0} mm sheet",
                            derived_finish.width.mm(),
                            derived_finish.height.mm(),
                            resolved_sheet.width.mm(),
                            resolved_sheet.height.mm(),
                        ),
                        detail: "Derived finished page dimensions from press sheet, margins, arrangement, gaps, and marks.".into(),
                    });
                derived_finish
            }
            Err(err) => {
                issues.push(block(None, &err.to_string()));
                base_finish_size
            }
        }
    } else {
        if matches!(
            effective_options.press_sheet_orientation,
            PressSheetOrientationMode::Automatic
        ) {
            effective_options.press_sheet = automatic_press_sheet_orientation(
                effective_options.press_sheet,
                base_finish_size,
                effective_gap,
                &effective_options,
            );
        }
        base_finish_size
    };

    let options = &effective_options;
    let book_page_count = book_sequence.len();
    let signatures = if options.binding.uses_signatures() {
        let sig_options = if options.binding == BindingType::SaddleStitch {
            // Saddle-stitch physically nests the entire booklet into one signature.
            let all_sheets = book_page_count
                .div_ceil(options.arrangement.pages_per_sheet())
                .max(1);
            SignatureOptions {
                policy: SignaturePolicy::PadToSize,
                maximum_sheets: all_sheets,
                minimum_sheets: None,
                last_signatures: None,
            }
        } else {
            options.signatures
        };
        allocate_signatures(
            book_page_count,
            options.arrangement.pages_per_sheet(),
            sig_options,
            options.creep,
        )?
    } else {
        Vec::new()
    };

    // Bindery thickness & blank-page advisories (Tier 2: non-blocking, 1-click fixes).
    if options.binding == BindingType::SaddleStitch
        && let Some(sig) = signatures.first()
        && sig.sheet_count() > 12
    {
        let mut fixes = vec![PreflightFix::SwitchToSewnSignatures {
            sheets_per_signature: options.arrangement.recommended_sheets_for_16_pages(),
        }];
        if matches!(options.creep, CreepOptions::None) {
            fixes.push(PreflightFix::EnablePaperCreep(
                PaperStockPreset::Office80Gsm,
            ));
        }
        issues.push(warn_with_fixes(
            None,
            format!(
                "saddle-stitch booklet nests {} sheets ({} pages); thick booklets may not fold flat and inner leaves will protrude without creep",
                sig.sheet_count(),
                book_page_count
            ),
            fixes,
        ));
    } else if options.binding.uses_multiple_signatures()
        && matches!(options.creep, CreepOptions::None)
        && signatures.iter().any(|s| s.sheet_count() >= 7)
    {
        issues.push(warn_with_fixes(
            None,
            "signatures of 7+ nested sheets accumulate noticeable fore-edge shingle; consider paper creep compensation",
            vec![PreflightFix::EnablePaperCreep(PaperStockPreset::Office80Gsm)],
        ));
    }

    if matches!(options.creep, CreepOptions::ManualTotal { total, .. } if total > Length::ZERO)
        && signatures.iter().any(|s| s.sheet_count() == 1)
    {
        issues.push(PreflightIssue {
            locations: Vec::new(),
            severity: PreflightSeverity::Warning,
            page: None,
            message: "single-sheet signatures have no nesting; their manual creep is zero".into(),
            fixes: Vec::new(),
        });
    }

    if options.press_margins_need_review {
        issues.push(block_with_fixes(
            None,
            "review migrated press margins: these now exclude artwork, bleed, and marks from the non-printable area",
            vec![PreflightFix::AcceptReviewedMargins],
        ));
    }

    let (printer_pages, physical_sheets, blank_pages, media_clearance) = plan_sheets(
        &sources,
        &book_sequence,
        finish_size,
        effective_gap,
        options,
        &signatures,
        &mut issues,
    );

    let trailing_padding: usize = signatures.iter().map(|s| s.padding_pages).sum();
    if options.binding.uses_multiple_signatures()
        && signatures.len() > 1
        && trailing_padding >= 4
        && options.signatures.policy != SignaturePolicy::Balanced
    {
        issues.push(warn_with_fixes(
            None,
            format!("final signature adds {trailing_padding} blank padding pages"),
            vec![PreflightFix::BalanceSignatures],
        ));
    }

    for placement in printer_pages
        .iter()
        .flat_map(|printer_page| &printer_page.placements)
    {
        let Some(source_index) = placement.source_page else {
            continue;
        };
        let required = placement.required_bleed();
        if !matches!(
            options.scaling,
            ScalingPolicy::FitFinish | ScalingPolicy::FitBleed
        ) && options.spine_gutter == Length::ZERO
            && [
                placement.available_bleed.top,
                placement.available_bleed.bottom,
                placement.available_bleed.left,
                placement.available_bleed.right,
            ]
            .iter()
            .any(|inset| inset.points() < -0.01)
        {
            issues.push(block_with_fixes(
                Some(source_index + 1),
                "transformed source does not cover the finished trim; change scale/alignment/creep or supply complete artwork (bleed acceptance cannot waive this)",
                vec![PreflightFix::ScalePagesToFit],
            ));
        }
        check_bleed(
            source_index + 1,
            placement.available_bleed,
            required,
            options,
            &mut issues,
        );
    }

    let outputs = plan_outputs(options.output, options.reverse_backs, &printer_pages);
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
        assumptions,
        statistics,
    })
}

/// Filter a completed full-book `ImpositionPlan`'s output page lists down to a
/// specific signature range (e.g. Signature 1 test proof) or physical sheet range
/// (e.g. reprinting jammed sheets) without disturbing signature balance, collation
/// staircase positions, or creep offsets.
pub fn scope_plan_outputs(plan: &ImpositionPlan, scope: &ExportScope) -> Result<ImpositionPlan> {
    if matches!(scope, ExportScope::All) {
        return Ok(plan.clone());
    }
    let allowed_sheets: Vec<usize> = match scope {
        ExportScope::All => (0..plan.physical_sheets.len()).collect(),
        ExportScope::Signatures(one_based_sigs) => {
            if !plan.options.binding.uses_signatures() {
                return Err(ImposeError::Config(
                    "signature export scope requires a signature-based binding".into(),
                ));
            }
            let mut sheets = Vec::new();
            for &sig_num in one_based_sigs {
                if sig_num == 0 || sig_num > plan.signatures.len() {
                    return Err(ImposeError::Config(format!(
                        "signature {sig_num} is out of range (job has {} signatures)",
                        plan.signatures.len()
                    )));
                }
                sheets.extend(plan.signatures[sig_num - 1].physical_sheets.clone());
            }
            sheets
        }
        ExportScope::PhysicalSheets(one_based_sheets) => {
            let mut sheets = Vec::new();
            for &sheet_num in one_based_sheets {
                if sheet_num == 0 || sheet_num > plan.physical_sheets.len() {
                    return Err(ImposeError::Config(format!(
                        "sheet {sheet_num} is out of range (job has {} sheets)",
                        plan.physical_sheets.len()
                    )));
                }
                if !sheets.contains(&(sheet_num - 1)) {
                    sheets.push(sheet_num - 1);
                }
            }
            sheets
        }
    };

    let mut scoped = plan.clone();
    for output in &mut scoped.outputs {
        output.printer_pages.retain(|&page_idx| {
            scoped
                .printer_pages
                .get(page_idx)
                .is_some_and(|p| allowed_sheets.contains(&p.physical_sheet))
        });
    }
    Ok(scoped)
}

fn grid_dimensions_for(options: &ProductionOptions) -> (usize, usize) {
    if options.binding.uses_signatures() {
        options.arrangement.grid_dimensions()
    } else {
        options.flat_arrangement.grid_dimensions()
    }
}

fn uses_internal_gap(options: &ProductionOptions) -> bool {
    if options.binding.uses_signatures() {
        !matches!(options.arrangement, PageArrangement::Folio)
    } else {
        let (cols, rows) = options.flat_arrangement.grid_dimensions();
        cols > 1 || rows > 1
    }
}

fn max_adjacent(i: Insets) -> Length {
    Length::from_points((i.left + i.right).points().max((i.top + i.bottom).points()))
}

#[derive(Debug, Clone)]
struct GridGeometry {
    column_gaps: Vec<Length>,
    row_gaps: Vec<Length>,
}

impl GridGeometry {
    fn new(cols: usize, rows: usize, gap: Length, folded: bool) -> Self {
        let column_gaps = (1..cols)
            .map(|boundary| {
                if folded && cols >= 2 && boundary == cols / 2 {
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

fn automatic_press_sheet_orientation(
    sheet: Size,
    finish: Size,
    gap: Length,
    options: &ProductionOptions,
) -> Size {
    let folded = options.binding.uses_signatures();
    let (cols, rows) = grid_dimensions_for(options);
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

fn suggest_larger_paper(needed_w_mm: f64, needed_h_mm: f64) -> Option<PaperSize> {
    let min_dim = needed_w_mm.min(needed_h_mm);
    let max_dim = needed_w_mm.max(needed_h_mm);
    let candidates = [
        PaperSize::A4,
        PaperSize::Letter,
        PaperSize::Sra4,
        PaperSize::A3,
        PaperSize::Tabloid,
        PaperSize::Sra3,
        PaperSize::A3Nobi,
        PaperSize::SuperB,
        PaperSize::A2,
        PaperSize::Sra2,
    ];
    for paper in candidates {
        let (pw, ph) = paper.dimensions_mm();
        let p_min = f64::from(pw.min(ph));
        let p_max = f64::from(pw.max(ph));
        if p_min + 0.05 >= min_dim && p_max + 0.05 >= max_dim {
            return Some(paper);
        }
    }
    None
}

fn plan_sheets(
    sources: &[PlannedSourcePage],
    book_sequence: &[Option<usize>],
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
    let book_count = book_sequence.len();
    let folded = o.binding.uses_signatures();
    let (cols, rows) = grid_dimensions_for(o);
    let slots_per_face = cols * rows;
    let capacity = if folded {
        o.arrangement.pages_per_sheet()
    } else if o.output == OutputPlan::Simplex {
        slots_per_face
    } else {
        slots_per_face * 2
    };
    let padded = if folded {
        signatures
            .iter()
            .map(PlannedSignature::sheet_count)
            .sum::<usize>()
            * capacity
    } else {
        book_count.div_ceil(capacity) * capacity
    };
    let sheet_count = padded / capacity;
    let grid = GridGeometry::new(cols, rows, gap, folded);
    let width = grid.width(finish);
    let height = grid.height(finish);
    let reserve = reserve(o, finish, gap);
    let env_w = width + reserve.left + reserve.right;
    let env_h = height + reserve.top + reserve.bottom;
    if env_w.points() > o.press_sheet.width.points() + 0.05
        || env_h.points() > o.press_sheet.height.points() + 0.05
    {
        let mut fixes = vec![PreflightFix::AutoSizeToSheet {
            preserve_aspect: true,
        }];
        // Check if disabling outer marks alone makes exact-fit grids (like 2×A5 on A4) fit!
        if o.marks.has_outer_marks()
            && width.points() <= o.press_sheet.width.points() + 0.05
            && height.points() <= o.press_sheet.height.points() + 0.05
        {
            fixes.insert(0, PreflightFix::DisableOuterMarks);
        }
        if let Some(larger) = suggest_larger_paper(env_w.mm(), env_h.mm()) {
            fixes.push(PreflightFix::SetPressSheet(larger));
        }
        issues.push(block_with_fixes(
            None,
            &format!(
                "layout plus bleed/mark envelope ({:.2} × {:.2} mm) does not fit the {:.2} × {:.2} mm press sheet",
                env_w.mm(),
                env_h.mm(),
                o.press_sheet.width.mm(),
                o.press_sheet.height.mm()
            ),
            fixes,
        ));
    }
    let ox = reserve.left + (o.press_sheet.width - width - reserve.left - reserve.right) / 2.0;
    let oy = reserve.bottom + (o.press_sheet.height - height - reserve.bottom - reserve.top) / 2.0;
    let media_clearance = Insets {
        top: o.press_sheet.height - (oy + height + reserve.top),
        bottom: oy - reserve.bottom,
        left: ox - reserve.left,
        right: o.press_sheet.width - (ox + width + reserve.right),
    };
    let total_signatures = signatures.len();
    let mut pages = Vec::new();
    let mut sheets = Vec::new();
    for sheet in 0..sheet_count {
        let signature = signatures
            .iter()
            .find(|s| s.physical_sheets.contains(&sheet));
        let (a_book, b_book) = if folded {
            signature_indices(sheet, signature.expect("allocated folded sheet"), o)
        } else {
            flat_indices(sheet, sheet_count, book_count, o)
        };
        let front = pages.len();
        pages.push(make_face(
            sheet,
            SheetFace::Front,
            &a_book,
            &FaceLayoutContext {
                book_sequence,
                cols,
                rows,
                ox,
                oy,
                finish,
                grid: &grid,
                options: o,
                sources,
                signature,
                total_signatures,
                total_sheets: sheet_count,
            },
        ));
        let back = if o.output == OutputPlan::Simplex {
            None
        } else {
            let n = pages.len();
            let mut back_page = make_face(
                sheet,
                SheetFace::Back,
                &b_book,
                &FaceLayoutContext {
                    book_sequence,
                    cols,
                    rows,
                    ox,
                    oy,
                    finish,
                    grid: &grid,
                    options: o,
                    sources,
                    signature,
                    total_signatures,
                    total_sheets: sheet_count,
                },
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
                    .chain(back_page.filled_marks.iter().map(|r| tx.transform_rect(*r)))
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
                        fixes: Vec::new(),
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
    let total_blank_faces = padded.saturating_sub(sources.len());
    (pages, sheets, total_blank_faces, media_clearance)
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
    let mut front: Vec<usize> = match o.arrangement {
        PageArrangement::Folio => vec![3, 0],
        PageArrangement::Quarto => vec![0, 7, 3, 4],
        PageArrangement::Octavo => vec![0, 15, 12, 3, 7, 8, 11, 4],
    };
    let (cols, rows) = o.arrangement.grid_dimensions();
    if o.direction == BindingDirection::RightToLeft {
        let orig = front.clone();
        for row in 0..rows {
            for col in 0..cols {
                front[row * cols + col] = orig[row * cols + (cols - 1 - col)];
            }
        }
    }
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

fn flat_indices(
    sheet: usize,
    sheet_count: usize,
    total_book_pages: usize,
    options: &ProductionOptions,
) -> (Vec<Option<usize>>, Vec<Option<usize>>) {
    let (cols, rows) = options.flat_arrangement.grid_dimensions();
    let slots = cols * rows;
    let in_bounds = |idx: usize| (idx < total_book_pages).then_some(idx);

    if options.output == OutputPlan::Simplex {
        let mut front = Vec::with_capacity(slots);
        for slot in 0..slots {
            let stack_slot = maybe_mirror_flat_slot(slot, cols, options.direction);
            let page_idx = if options.flat_arrangement.uses_cut_and_stack() {
                stack_slot * sheet_count + sheet
            } else {
                sheet * slots + stack_slot
            };
            front.push(in_bounds(page_idx));
        }
        return (front, Vec::new());
    }

    if options.flat_arrangement == FlatArrangement::TwoUpSequential {
        let s = sheet * 4;
        let mut front_order = vec![s, s + 2];
        if options.direction == BindingDirection::RightToLeft {
            front_order.swap(0, 1);
        }
        let back_order = duplex_back_order(&front_order, 2, 1, options);
        return (
            front_order.into_iter().map(in_bounds).collect(),
            back_order.into_iter().map(in_bounds).collect(),
        );
    }

    // Printshop Cut & Stack (also exact for OneUp where slots == 1):
    // Stack `stack_idx` (0..slots) holds leaves `stack_idx * sheet_count .. (stack_idx + 1) * sheet_count`.
    // Cutting the printed stack into `slots` sub-stacks and placing Stack 0 on Stack 1 on ...
    // collates the entire book in 1..N order with zero manual leaf interleaving.
    let mut front = vec![None; slots];
    let mut back = vec![None; slots];
    for (front_slot, front_cell) in front.iter_mut().enumerate() {
        let stack_idx = maybe_mirror_flat_slot(front_slot, cols, options.direction);
        let leaf = stack_idx * sheet_count + sheet;
        let front_page = leaf * 2;
        let back_page = leaf * 2 + 1;
        *front_cell = in_bounds(front_page);
        let back_slot = duplex_partner_slot(front_slot, cols, rows, options);
        back[back_slot] = in_bounds(back_page);
    }
    (front, back)
}

fn maybe_mirror_flat_slot(slot: usize, cols: usize, direction: BindingDirection) -> usize {
    if direction == BindingDirection::RightToLeft && cols > 1 {
        let row = slot / cols;
        let col = slot % cols;
        row * cols + (cols - 1 - col)
    } else {
        slot
    }
}

/// Put the opposite side of each leaf in the slot reached by the selected
/// physical duplex flip.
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

fn duplex_partner_slot(
    slot: usize,
    cols: usize,
    rows: usize,
    options: &ProductionOptions,
) -> usize {
    let row = slot / cols;
    let col = slot % cols;
    let mirror_columns = options
        .duplex_flip
        .mirrors_horizontally(options.press_sheet);
    if mirror_columns {
        row * cols + (cols - 1 - col)
    } else {
        (rows - 1 - row) * cols + col
    }
}

struct FaceLayoutContext<'a> {
    book_sequence: &'a [Option<usize>],
    cols: usize,
    rows: usize,
    ox: Length,
    oy: Length,
    finish: Size,
    grid: &'a GridGeometry,
    options: &'a ProductionOptions,
    sources: &'a [PlannedSourcePage],
    signature: Option<&'a PlannedSignature>,
    total_signatures: usize,
    total_sheets: usize,
}

fn make_face(
    sheet: usize,
    face: SheetFace,
    book_indices: &[Option<usize>],
    ctx: &FaceLayoutContext<'_>,
) -> PlannedPrinterPage {
    let FaceLayoutContext {
        book_sequence,
        cols,
        rows,
        ox,
        oy,
        finish,
        grid,
        options: o,
        sources,
        signature,
        total_signatures,
        total_sheets,
    } = *ctx;
    let mut placements = Vec::new();
    let mut trims = Vec::new();
    let mut bleeds = Vec::new();
    for (i, book_idx_opt) in book_indices.iter().copied().enumerate() {
        let source_idx = book_idx_opt.and_then(|b| book_sequence.get(b).copied().flatten());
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

        let spine_side = resolve_spine_side(roles, book_idx_opt, o);
        let content_trim = apply_spine_gutter(trim, spine_side, o.spine_gutter);
        let target = if scale_to_bleed { bleed } else { content_trim };

        let source_page = source_idx.and_then(|index| sources.get(index));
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
            placement_transform_with_spine(source_size, target, o.scaling, o.alignment, spine_side);
        let creep = placement_creep(sheet, roles, o, signature);
        let creep_sign = if roles[2] == EdgeRole::Spine {
            1.0
        } else if roles[3] == EdgeRole::Spine {
            -1.0
        } else {
            0.0
        };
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
            source_page: source_idx,
            book_page: book_idx_opt,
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
        filled_marks: Vec::new(),
        slug_labels: Vec::new(),
        page_transform: AffineTransform::IDENTITY,
    };
    let press_margins = match o.press_margins {
        PressMargins::Manual(m) => m,
        PressMargins::Automatic => Insets::uniform(Length::ZERO),
    };
    let planned_marks = crate::marks::plan_marks(
        &page,
        &o.marks,
        signature,
        total_signatures,
        total_sheets,
        o.press_sheet,
        press_margins,
    );
    page.marks = planned_marks.lines;
    page.filled_marks = planned_marks.filled_rects;
    page.slug_labels = planned_marks.slugs;
    page
}

fn resolve_spine_side(
    roles: [EdgeRole; 4],
    book_page: Option<usize>,
    options: &ProductionOptions,
) -> SpineSide {
    if options.binding.uses_signatures() {
        if roles[2] == EdgeRole::Spine {
            SpineSide::Left
        } else if roles[3] == EdgeRole::Spine {
            SpineSide::Right
        } else {
            SpineSide::None
        }
    } else if let Some(book_idx) = book_page {
        let is_odd_human_page = book_idx % 2 == 0;
        match (options.direction, is_odd_human_page) {
            (BindingDirection::LeftToRight, true) | (BindingDirection::RightToLeft, false) => {
                SpineSide::Left
            }
            (BindingDirection::LeftToRight, false) | (BindingDirection::RightToLeft, true) => {
                SpineSide::Right
            }
        }
    } else {
        SpineSide::None
    }
}

fn apply_spine_gutter(trim: Rect, spine_side: SpineSide, gutter: Length) -> Rect {
    if gutter <= Length::ZERO || spine_side == SpineSide::None {
        return trim;
    }
    let clamped = Length::from_points(gutter.points().min(trim.width().points() * 0.45));
    match spine_side {
        SpineSide::Left => Rect::new(Point::new(trim.min.x + clamped, trim.min.y), trim.max),
        SpineSide::Right => Rect::new(trim.min, Point::new(trim.max.x - clamped, trim.max.y)),
        SpineSide::None => trim,
    }
}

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
        if o.binding == BindingType::LoosePerfect
            && cols == 2
            && rows == 1
            && o.bleed.crossover > Length::ZERO
        {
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

#[cfg(test)]
fn placement_transform(
    source: Size,
    target: Rect,
    p: ScalingPolicy,
    a: PageAlignment,
) -> (AffineTransform, (f64, f64)) {
    placement_transform_with_spine(source, target, p, a, SpineSide::None)
}

fn placement_transform_with_spine(
    source: Size,
    target: Rect,
    p: ScalingPolicy,
    a: PageAlignment,
    spine_side: SpineSide,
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
        PageAlignment::SpineCenter => match spine_side {
            SpineSide::Left => 0.0,
            SpineSide::Right => 1.0,
            SpineSide::None => 0.5,
        },
        _ => 1.0,
    };
    let ay = match a {
        PageAlignment::BottomLeft | PageAlignment::Bottom | PageAlignment::BottomRight => 0.0,
        PageAlignment::Left
        | PageAlignment::Center
        | PageAlignment::Right
        | PageAlignment::SpineCenter => 0.5,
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
    let (cols, rows) = grid_dimensions_for(o);
    let grid = GridGeometry::new(cols, rows, gap, folded);
    let page = make_face(
        0,
        SheetFace::Front,
        &vec![None; cols * rows],
        &FaceLayoutContext {
            book_sequence: &[],
            cols,
            rows,
            ox: Length::ZERO,
            oy: Length::ZERO,
            finish,
            grid: &grid,
            options: o,
            sources: &[],
            signature: None,
            total_signatures: 0,
            total_sheets: 0,
        },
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
        .chain(page.filled_marks.iter().copied())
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

fn plan_outputs(
    k: OutputPlan,
    reverse_backs: bool,
    p: &[PlannedPrinterPage],
) -> Vec<PlannedOutput> {
    let filtered = |face| {
        p.iter()
            .enumerate()
            .filter_map(|(i, p)| (p.face == face).then_some(i))
            .collect::<Vec<_>>()
    };
    match k {
        OutputPlan::DuplexInterleaved => vec![PlannedOutput {
            role: OutputRole::Interleaved,
            printer_pages: (0..p.len()).collect(),
            filename_suffix: "",
        }],
        OutputPlan::SeparateFrontBack => {
            let mut backs = filtered(SheetFace::Back);
            if reverse_backs {
                backs.reverse();
            }
            vec![
                PlannedOutput {
                    role: OutputRole::Fronts,
                    printer_pages: filtered(SheetFace::Front),
                    filename_suffix: "-fronts",
                },
                PlannedOutput {
                    role: OutputRole::Backs,
                    printer_pages: backs,
                    filename_suffix: "-backs",
                },
            ]
        }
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
    use crate::{BleedOptions, FinishSizeBasis, ImposeError, SignatureOptions};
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

    fn doc_sized(width_pt: f64, height_pt: f64, trim: bool, bleed: f64) -> Document {
        let mut d = Document::with_version("1.7");
        let pages = d.new_object_id();
        let mut p = dictionary! {
            "Type" => "Page",
            "Parent" => pages,
            "MediaBox" => vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Real(width_pt as f32),
                Object::Real(height_pt as f32),
            ]
        };
        if trim {
            p.set(
                "TrimBox",
                vec![
                    Object::Real(bleed as f32),
                    Object::Real(bleed as f32),
                    Object::Real((width_pt - bleed) as f32),
                    Object::Real((height_pt - bleed) as f32),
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

    fn doc(trim: bool, bleed: f64) -> Document {
        doc_sized(200.0, 300.0, trim, bleed)
    }

    #[test]
    fn default_auto_mode_accepts_plain_white_margin_pdfs_without_errors() {
        // Two A5 pages (148 × 210 mm) on an A4 sheet (297 × 210 mm) without explicit
        // TrimBox or BleedBox must pass out of the box with zero blocking errors!
        let a5 = Size::from_mm(148.0, 210.0);
        let d = doc_sized(a5.width.points(), a5.height.points(), false, 0.0);
        let p = analyze_imposition(&[d.clone(), d], &ProductionOptions::default()).unwrap();
        assert!(
            !p.has_blocking_errors(),
            "unexpected issues: {:?}",
            p.issues
        );
    }

    #[test]
    fn strict_explicit_trim_box_mode_still_blocks_when_trim_is_missing() {
        let opts = ProductionOptions {
            finish_size: FinishSizeBasis::ExplicitTrimBox,
            ..ProductionOptions::default()
        };
        let p = analyze_imposition(&[doc(false, 0.0)], &opts).unwrap();
        assert!(p.has_blocking_errors());
    }

    #[test]
    fn fit_sheet_solver_computes_exact_page_size_for_margins_gaps_and_marks() {
        let mut opts = ProductionOptions {
            finish_size: FinishSizeBasis::FitSheet {
                preserve_aspect: false,
            },
            binding: BindingType::SewnCase,
            arrangement: PageArrangement::Quarto,
            press_sheet: Size::from_mm(297.0, 210.0), // A4
            ..ProductionOptions::default()
        }
        .with_test_margins_and_marks();
        let a4_page = Size::from_mm(210.0, 297.0);
        let docs: Vec<_> = (0..8)
            .map(|_| doc_sized(a4_page.width.points(), a4_page.height.points(), false, 0.0))
            .collect();
        let plan = analyze_imposition(&docs, &opts).unwrap();
        assert!(!plan.has_blocking_errors(), "issues: {:?}", plan.issues);
        assert!(plan.finish_size.width.mm() > 80.0 && plan.finish_size.width.mm() < 105.0);
        assert!(plan.finish_size.height.mm() > 125.0 && plan.finish_size.height.mm() < 148.5);
        assert!(plan.media_clearance.left.mm() >= -0.01);
        assert!(plan.media_clearance.top.mm() >= -0.01);

        // Preserve-aspect mode matches the A4 aspect ratio (1 : √2).
        opts.finish_size = FinishSizeBasis::FitSheet {
            preserve_aspect: true,
        };
        let prop_plan = analyze_imposition(&docs, &opts).unwrap();
        assert!(!prop_plan.has_blocking_errors());
        let ratio = prop_plan.finish_size.width.mm() / prop_plan.finish_size.height.mm();
        assert!((ratio - 210.0 / 297.0).abs() < 0.005, "ratio={ratio}");
    }

    #[test]
    fn saddle_stitch_nests_entire_booklet_into_one_signature() {
        let opts = ProductionOptions {
            binding: BindingType::SaddleStitch,
            arrangement: PageArrangement::Folio,
            press_sheet: Size::from_mm(500.0, 500.0),
            signatures: SignatureOptions {
                maximum_sheets: 1, // ignored for SaddleStitch!
                ..SignatureOptions::default()
            },
            ..ProductionOptions::default()
        };
        let docs: Vec<_> = (0..24).map(|_| doc(false, 0.0)).collect();
        let plan = analyze_imposition(&docs, &opts).unwrap();
        assert_eq!(plan.signatures.len(), 1);
        assert_eq!(plan.signatures[0].sheet_count(), 6);
        // Outermost sheet front must pair Page 24 (idx 23) with Page 1 (idx 0)!
        assert_eq!(
            plan.printer_pages[0]
                .placements
                .iter()
                .map(|p| p.source_page)
                .collect::<Vec<_>>(),
            vec![Some(23), Some(0)]
        );
    }

    #[test]
    fn cut_and_stack_collates_two_stacks_with_one_guillotine_cut() {
        let opts = ProductionOptions {
            binding: BindingType::LoosePerfect,
            flat_arrangement: FlatArrangement::TwoUpCutAndStack,
            press_sheet: Size::from_mm(500.0, 500.0),
            ..ProductionOptions::default()
        };
        let docs: Vec<_> = (0..16).map(|_| doc(false, 0.0)).collect();
        let plan = analyze_imposition(&docs, &opts).unwrap();
        assert_eq!(plan.physical_sheets.len(), 4);
        // Left stack across sheets 0..4 holds pages 1..8 (indices 0..8);
        // Right stack across sheets 0..4 holds pages 9..16 (indices 8..16)!
        let mut left_stack = Vec::new();
        let mut right_stack = Vec::new();
        for sheet in &plan.physical_sheets {
            let front = &plan.printer_pages[sheet.front];
            let back = &plan.printer_pages[sheet.back.unwrap()];
            let back_partner_0 = duplex_partner_slot(0, 2, 1, &plan.options);
            let back_partner_1 = duplex_partner_slot(1, 2, 1, &plan.options);
            left_stack.push(front.placements[0].source_page.unwrap());
            left_stack.push(back.placements[back_partner_0].source_page.unwrap());
            right_stack.push(front.placements[1].source_page.unwrap());
            right_stack.push(back.placements[back_partner_1].source_page.unwrap());
        }
        left_stack.extend(right_stack);
        assert_eq!(left_stack, (0..16).collect::<Vec<_>>());
    }

    #[test]
    fn rtl_folio_places_page_one_to_left_of_spine_and_registers_backs() {
        let opts = ProductionOptions {
            direction: BindingDirection::RightToLeft,
            arrangement: PageArrangement::Folio,
            press_sheet: Size::from_mm(500.0, 350.0),
            press_sheet_orientation: PressSheetOrientationMode::Manual,
            ..ProductionOptions::default()
        };
        let docs: Vec<_> = (0..4).map(|_| doc(false, 0.0)).collect();
        let plan = analyze_imposition(&docs, &opts).unwrap();
        // RTL Folio Front: [Page 1 (idx 0) | Spine | Page 4 (idx 3)]
        assert_eq!(
            plan.printer_pages[0]
                .placements
                .iter()
                .map(|p| p.source_page)
                .collect::<Vec<_>>(),
            vec![Some(0), Some(3)]
        );
        // Duplex partner behind Page 1 must be Page 2 (idx 1)!
        let partner_0 = duplex_partner_slot(0, 2, 1, &plan.options);
        assert_eq!(
            plan.printer_pages[1].placements[partner_0].source_page,
            Some(1)
        );
    }

    #[test]
    fn skip_cover_and_flyleaves_preserve_recto_parity_and_partial_export_keeps_creep() {
        let mut job = ImpositionJobOptions::default();
        job.source_specs.push(SourcePageSpec {
            skip_first_page: true, // drop cover p.1
            ..SourcePageSpec::default()
        });
        job.production.binding = BindingType::SewnCase;
        job.production.press_sheet = Size::from_mm(500.0, 500.0);
        job.production.front_flyleaves = 1; // 2 blank pages before Title Page
        job.production.creep = CreepOptions::ManualTotal {
            total: Length::from_mm(1.6),
            direction: CreepDirection::In,
        };
        let mut multi_page = Document::with_version("1.7");
        let root = multi_page.new_object_id();
        let kids: Vec<_> = (0..17)
            .map(|_| {
                Object::Reference(multi_page.add_object(dictionary! {
                    "Type" => "Page",
                    "Parent" => root,
                    "MediaBox" => vec![0.into(), 0.into(), 200.into(), 300.into()],
                }))
            })
            .collect();
        multi_page.objects.insert(
            root,
            Object::Dictionary(dictionary! {"Type"=>"Pages","Kids"=>kids,"Count"=>17}),
        );
        let cat = multi_page.add_object(dictionary! {"Type"=>"Catalog","Pages"=>root});
        multi_page.trailer.set("Root", cat);
        let snap = PdfSourceSnapshot::from_document(
            crate::SourceIdentity::Generated("book".into()),
            multi_page,
        )
        .unwrap();

        let full_plan = analyze_imposition_job(&[snap], &job).unwrap();
        assert_eq!(full_plan.sources.len(), 16); // cover dropped
        // 1 front flyleaf (2 blanks) + 16 content pages = 18 book pages -> Title Page is Book Page 3 (index 2, an odd Recto!)
        let title_placement = full_plan
            .printer_pages
            .iter()
            .flat_map(|p| &p.placements)
            .find(|p| p.source_page == Some(0))
            .unwrap();
        assert_eq!(title_placement.book_page, Some(2));

        let sig1_only = scope_plan_outputs(&full_plan, &ExportScope::Signatures(vec![1])).unwrap();
        assert!(
            sig1_only.outputs[0].printer_pages.len() < full_plan.outputs[0].printer_pages.len()
        );
        assert_eq!(sig1_only.signatures, full_plan.signatures);
    }

    #[test]
    fn malformed_text_maps_block_print_output() {
        let mut source = doc(true, 10.0);
        let oversized = "0041".repeat(pj_geometry::MAX_REASONABLE_TOUNICODE_MAPPING_BYTES / 2 + 1);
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
                fixes: Vec::new(),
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
            bleed: BleedOptions::explicit_three_mm(),
            press_sheet: Size::from_mm(500.0, 500.0),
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
            bleed: BleedOptions::explicit_three_mm(),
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
            flat_arrangement: FlatArrangement::TwoUpSequential,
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
        let options = ProductionOptions {
            finish_size: FinishSizeBasis::MediaBoxOverride,
            binding: BindingType::LoosePerfect,
            flat_arrangement: FlatArrangement::TwoUpSequential,
            output: OutputPlan::Simplex,
            press_sheet: Size::from_mm(500.0, 500.0),
            ..ProductionOptions::default()
        };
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
            bleed: BleedOptions::explicit_three_mm(),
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
    fn separate_front_back_and_reverse_backs_account_properly() {
        let mut o = ProductionOptions {
            finish_size: FinishSizeBasis::MediaBoxOverride,
            binding: BindingType::LoosePerfect,
            output: OutputPlan::SeparateFrontBack,
            reverse_backs: true,
            press_sheet: Size::from_mm(500.0, 500.0),
            ..ProductionOptions::default()
        };
        o.bleed.accept_insufficient = true;
        let docs: Vec<_> = (0..8).map(|_| doc(false, 0.0)).collect();
        let plan = analyze_imposition(&docs, &o).unwrap();
        assert_eq!(plan.outputs.len(), 2);
        assert_eq!(plan.outputs[0].printer_pages, vec![0, 2]);
        assert_eq!(plan.outputs[1].printer_pages, vec![3, 1]);
        assert_eq!(plan.statistics.physical_sheets, 2);
    }

    #[test]
    fn manual_total_creep_moves_each_page_half_by_nesting_depth() {
        let mut o = ProductionOptions {
            binding: BindingType::SewnCase,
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
            binding: BindingType::SewnCase,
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
            binding: BindingType::SewnCase,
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
            vec![180, 180, 0, 0]
        );
        assert_eq!(
            signature_rotations(&back, SheetFace::Back, &options),
            vec![180, 180, 0, 0]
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
    fn every_signature_leaf_pair_registers_for_both_duplex_flips_and_directions() {
        for direction in [BindingDirection::LeftToRight, BindingDirection::RightToLeft] {
            for (arrangement, press_sheet) in [
                (PageArrangement::Folio, Size::from_mm(483.0, 329.0)),
                (PageArrangement::Quarto, Size::from_mm(329.0, 483.0)),
                (PageArrangement::Octavo, Size::from_mm(483.0, 329.0)),
            ] {
                for duplex_flip in [FlipAxis::LongEdge, FlipAxis::ShortEdge] {
                    let options = ProductionOptions {
                        binding: BindingType::SewnCase,
                        direction,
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
        );

        options.arrangement = PageArrangement::Quarto;
        assert_eq!(
            automatic_press_sheet_orientation(sheet, finish, Length::ZERO, &options),
            Size::from_mm(329.0, 483.0),
        );

        options.arrangement = PageArrangement::Octavo;
        assert_eq!(
            automatic_press_sheet_orientation(sheet, finish, Length::ZERO, &options),
            Size::from_mm(483.0, 329.0),
        );
    }

    #[test]
    fn manual_press_sheet_orientation_is_preserved() {
        let sheet = Size::from_mm(329.0, 483.0);
        let options = ProductionOptions {
            finish_size: FinishSizeBasis::MediaBoxOverride,
            press_sheet: sheet,
            press_sheet_orientation: PressSheetOrientationMode::Manual,
            arrangement: PageArrangement::Folio,
            ..ProductionOptions::default()
        };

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
            binding: BindingType::SewnCase,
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
                signature_slot_rotation(front_slot, SheetFace::Front, cols, rows, options),
                signature_slot_rotation(back_slot, SheetFace::Back, cols, rows, options),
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
            press_sheet: Size::from_mm(500.0, 500.0),
            duplex_calibration: crate::DuplexCalibration::from_mm_and_deg(2.0, -1.5, -0.5),
            ..ProductionOptions::default()
        };
        let source = doc(true, 10.0);
        let plan = analyze_imposition(std::slice::from_ref(&source), &calibrated_options).unwrap();

        assert_eq!(
            plan.printer_pages[0].page_transform,
            AffineTransform::IDENTITY
        );

        let expected = calibrated_options
            .duplex_calibration
            .back_page_transform(plan.options.press_sheet);
        assert_eq!(plan.printer_pages[1].page_transform, expected);
        assert_ne!(
            plan.printer_pages[1].page_transform,
            AffineTransform::IDENTITY
        );
    }

    trait TestProductionExt {
        fn with_test_margins_and_marks(self) -> Self;
    }

    impl TestProductionExt for ProductionOptions {
        fn with_test_margins_and_marks(mut self) -> Self {
            self.press_margins = PressMargins::Manual(Insets::uniform(Length::from_mm(5.0)));
            self.marks = crate::ProductionMarks::full_guillotine(self.binding);
            self
        }
    }
}
