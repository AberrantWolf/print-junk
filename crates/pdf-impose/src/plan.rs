//! Authoritative production plan and structural preflight.

use crate::{BindingType, FlipAxis, ImposeError, PageArrangement, Result, Rotation};
use lopdf::Document;
use pdf_geometry::{BoxOrigin, PageGeometry, analyze_document};
use pdf_units::{AffineTransform, Insets, Length, Point, Rect, Size};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FinishSizeBasis {
    ExplicitTrimBox,
    CropBoxOverride,
    MediaBoxOverride,
    Custom(Size),
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ScalingPolicy {
    ActualSize,
    FitFinish,
    FillFinish,
    FitBleed,
    FillBleed,
    Custom { x_percent: f64, y_percent: f64 },
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PageAlignment {
    TopLeft,
    Top,
    TopRight,
    Left,
    #[default]
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BleedRepair {
    #[default]
    None,
    VectorMirror,
    RasterMirror,
    RasterRepeatEdge,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RasterResolution(pub u16);
impl Default for RasterResolution {
    fn default() -> Self {
        Self(300)
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BleedOptions {
    pub required: Insets,
    pub repair: BleedRepair,
    pub raster_resolution: RasterResolution,
    pub accept_insufficient: bool,
    pub crossover: Length,
}
impl Default for BleedOptions {
    fn default() -> Self {
        Self {
            required: Insets::uniform(Length::from_mm(3.0)),
            repair: BleedRepair::None,
            raster_resolution: RasterResolution::default(),
            accept_insufficient: false,
            crossover: Length::ZERO,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PageGap {
    AutomaticDoubleCut,
    Custom(Length),
    SingleCut,
}
impl Default for PageGap {
    fn default() -> Self {
        Self::AutomaticDoubleCut
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OutputPlan {
    #[default]
    DuplexInterleaved,
    SeparateFrontBack,
    Simplex,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CreepDirection {
    #[default]
    In,
    Out,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CreepOptions {
    None,
    ManualTotal {
        total: Length,
        direction: CreepDirection,
    },
    CaliperEstimate {
        caliper: Length,
        direction: CreepDirection,
    },
}
impl Default for CreepOptions {
    fn default() -> Self {
        Self::None
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PressMargins {
    Automatic,
    Manual(Insets),
}
impl Default for PressMargins {
    fn default() -> Self {
        Self::Automatic
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MarkOffset {
    Automatic,
    Custom(Length),
}
impl Default for MarkOffset {
    fn default() -> Self {
        Self::Automatic
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProductionMarks {
    pub trim: bool,
    pub bleed: bool,
    pub fold: bool,
    pub registration: bool,
    pub sewing: bool,
    pub collation: bool,
    pub weight: Length,
    pub length: Length,
    pub gray: f64,
    pub offset: MarkOffset,
}
impl Default for ProductionMarks {
    fn default() -> Self {
        Self {
            trim: false,
            bleed: false,
            fold: false,
            registration: false,
            sewing: false,
            collation: false,
            weight: Length::from_points(0.25),
            length: Length::from_mm(5.0),
            gray: 0.0,
            offset: MarkOffset::Automatic,
        }
    }
}
impl ProductionMarks {
    pub fn any(self) -> bool {
        self.trim || self.bleed || self.fold || self.registration || self.sewing || self.collation
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProductionOptions {
    pub finish_size: FinishSizeBasis,
    pub scaling: ScalingPolicy,
    pub alignment: PageAlignment,
    pub bleed: BleedOptions,
    pub page_gap: PageGap,
    pub press_sheet: Size,
    pub press_margins: PressMargins,
    pub output: OutputPlan,
    pub duplex_flip: FlipAxis,
    pub binding: BindingType,
    pub arrangement: PageArrangement,
    pub sheets_per_signature: usize,
    pub source_rotation: Rotation,
    pub creep: CreepOptions,
    pub marks: ProductionMarks,
}
impl Default for ProductionOptions {
    fn default() -> Self {
        Self {
            finish_size: FinishSizeBasis::ExplicitTrimBox,
            scaling: ScalingPolicy::ActualSize,
            alignment: PageAlignment::Center,
            bleed: BleedOptions::default(),
            page_gap: PageGap::default(),
            press_sheet: Size::from_mm(431.8, 279.4),
            press_margins: PressMargins::Automatic,
            output: OutputPlan::DuplexInterleaved,
            duplex_flip: FlipAxis::LongEdge,
            binding: BindingType::Signature,
            arrangement: PageArrangement::Folio,
            sheets_per_signature: 1,
            source_rotation: Rotation::None,
            creep: CreepOptions::None,
            marks: ProductionMarks::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreflightSeverity {
    Warning,
    Blocking,
}
#[derive(Debug, Clone, PartialEq)]
pub struct PreflightIssue {
    pub severity: PreflightSeverity,
    pub page: Option<usize>,
    pub message: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeRole {
    TrimCut,
    Fold,
    Spine,
    Crossover,
}
#[derive(Debug, Clone)]
pub struct PlannedSourcePage {
    pub document_index: usize,
    pub geometry: PageGeometry,
    pub finish_rect: Rect,
    pub bleed_rect: Rect,
    pub available_bleed: Insets,
}
#[derive(Debug, Clone)]
pub struct PlannedPlacement {
    pub source_page: Option<usize>,
    pub trim_rect: Rect,
    pub bleed_rect: Rect,
    pub clip_rect: Rect,
    pub transform: AffineTransform,
    pub rotation_degrees: i32,
    pub edge_roles: [EdgeRole; 4],
    pub synthetic_bleed: bool,
    pub scale_percent: (f64, f64),
    pub creep: Length,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SheetFace {
    Front,
    Back,
}
#[derive(Debug, Clone)]
pub struct PlannedPrinterPage {
    pub physical_sheet: usize,
    pub face: SheetFace,
    pub placements: Vec<PlannedPlacement>,
    pub fold_lines: Vec<(Point, Point)>,
    pub trim_lines: Vec<(Point, Point)>,
    pub bleed_lines: Vec<(Point, Point)>,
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
#[derive(Debug, Clone, PartialEq)]
pub struct PlanStatistics {
    pub source_pages: usize,
    pub blank_pages: usize,
    pub physical_sheets: usize,
    pub printer_pages: usize,
    pub signatures: Option<usize>,
    pub maximum_creep: Length,
}
#[derive(Debug, Clone)]
pub struct ImpositionPlan {
    pub options: ProductionOptions,
    pub sources: Vec<PlannedSourcePage>,
    pub finish_size: Size,
    pub effective_gap: Length,
    pub printer_pages: Vec<PlannedPrinterPage>,
    pub physical_sheets: Vec<PlannedPhysicalSheet>,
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
    documents: &[Document],
    options: &ProductionOptions,
) -> Result<ImpositionPlan> {
    validate_options(options)?;
    let mut issues = Vec::new();
    let mut sources = Vec::new();
    for (document_index, doc) in documents.iter().enumerate() {
        for geometry in analyze_document(doc)? {
            let page = geometry.page_number;
            let raw = match options.finish_size {
                FinishSizeBasis::ExplicitTrimBox => {
                    if geometry.trim_box.origin != BoxOrigin::Explicit {
                        issues.push(block(Some(page),"TrimBox is not explicit; select CropBox, MediaBox, or a custom finished size"));
                    }
                    geometry.trim_box.rect
                }
                FinishSizeBasis::CropBoxOverride => geometry.crop_box.rect,
                FinishSizeBasis::MediaBoxOverride => geometry.media_box,
                FinishSizeBasis::Custom(size) => Rect::from_origin_size(Point::default(), size),
            };
            let finish_rect = if matches!(options.finish_size, FinishSizeBasis::Custom(_)) {
                raw
            } else {
                geometry.normalized_rect(raw)
            };
            let bleed_rect = geometry.normalized_rect(geometry.bleed_box.rect);
            let available = Insets {
                top: bleed_rect.max.y - finish_rect.max.y,
                bottom: finish_rect.min.y - bleed_rect.min.y,
                left: finish_rect.min.x - bleed_rect.min.x,
                right: bleed_rect.max.x - finish_rect.max.x,
            };
            check_bleed(page, available, options, &mut issues);
            sources.push(PlannedSourcePage {
                document_index,
                geometry,
                finish_rect,
                bleed_rect,
                available_bleed: available,
            });
        }
    }
    if sources.is_empty() {
        return Err(ImposeError::NoPages);
    }
    let finish_size = match options.finish_size {
        FinishSizeBasis::Custom(s) => s,
        _ => sources[0].finish_rect.size(),
    };
    if !matches!(options.finish_size, FinishSizeBasis::Custom(_)) {
        for source in &sources[1..] {
            if !sizes_match(finish_size, source.finish_rect.size()) {
                issues.push(block(Some(source.geometry.page_number),"finished size differs from the first page; choose a custom finished size to normalize the job"));
            }
        }
    }
    let needed_gap = max_adjacent(options.bleed.required);
    let effective_gap = match options.page_gap {
        PageGap::AutomaticDoubleCut => needed_gap,
        PageGap::Custom(g) => {
            if g.points() < needed_gap.points() {
                issues.push(block(None,&format!("custom page gap {:.2} mm is smaller than the {:.2} mm required for adjacent bleeds; choose single cut to approve overlap",g.mm(),needed_gap.mm())));
            }
            g
        }
        PageGap::SingleCut => Length::ZERO,
    };
    let (printer_pages, physical_sheets, blank_pages, signatures) = plan_sheets(
        sources.len(),
        finish_size,
        effective_gap,
        options,
        &mut issues,
    );
    let outputs = plan_outputs(options.output, &printer_pages);
    let maximum_creep = total_creep(options);
    let statistics = PlanStatistics {
        source_pages: sources.len(),
        blank_pages,
        physical_sheets: physical_sheets.len(),
        printer_pages: printer_pages.len(),
        signatures,
        maximum_creep,
    };
    Ok(ImpositionPlan {
        options: options.clone(),
        sources,
        finish_size,
        effective_gap,
        printer_pages,
        physical_sheets,
        outputs,
        issues,
        statistics,
    })
}

fn validate_options(o: &ProductionOptions) -> Result<()> {
    if !o.press_sheet.is_valid() {
        return Err(ImposeError::Config(
            "press sheet dimensions must be finite and positive".into(),
        ));
    }
    if o.sheets_per_signature == 0 {
        return Err(ImposeError::Config(
            "sheets per signature must be at least one".into(),
        ));
    }
    if !o.bleed.required.is_non_negative_finite() {
        return Err(ImposeError::Config(
            "required bleed must be finite and non-negative".into(),
        ));
    }
    if let ScalingPolicy::Custom {
        x_percent,
        y_percent,
    } = o.scaling
        && (!x_percent.is_finite()
            || !y_percent.is_finite()
            || x_percent <= 0.0
            || y_percent <= 0.0)
    {
        return Err(ImposeError::Config(
            "custom scale percentages must be finite and positive".into(),
        ));
    }
    if o.marks.any() && (!o.marks.gray.is_finite() || !(0.0..=1.0).contains(&o.marks.gray)) {
        return Err(ImposeError::Config(
            "mark gray must be between zero and one".into(),
        ));
    }
    Ok(())
}
fn block(page: Option<usize>, message: &str) -> PreflightIssue {
    PreflightIssue {
        severity: PreflightSeverity::Blocking,
        page,
        message: message.into(),
    }
}
fn sizes_match(a: Size, b: Size) -> bool {
    (a.width.mm() - b.width.mm()).abs() <= 0.01 && (a.height.mm() - b.height.mm()).abs() <= 0.01
}
fn max_adjacent(i: Insets) -> Length {
    Length::from_points((i.left + i.right).points().max((i.top + i.bottom).points()))
}
fn check_bleed(page: usize, a: Insets, o: &ProductionOptions, issues: &mut Vec<PreflightIssue>) {
    for (name, got, need) in [
        ("top", a.top, o.bleed.required.top),
        ("bottom", a.bottom, o.bleed.required.bottom),
        ("inside", a.left, o.bleed.required.left),
        ("outside", a.right, o.bleed.required.right),
    ] {
        if got.points() < need.points() {
            if o.bleed.repair == BleedRepair::None && !o.bleed.accept_insufficient {
                issues.push(block(
                    Some(page),
                    &format!(
                        "{name} bleed is {:.2} mm; {:.2} mm is required",
                        got.mm(),
                        need.mm()
                    ),
                ))
            } else {
                issues.push(PreflightIssue {
                    severity: PreflightSeverity::Warning,
                    page: Some(page),
                    message: format!(
                        "{name} bleed shortfall will be {}",
                        if o.bleed.repair == BleedRepair::None {
                            "accepted"
                        } else {
                            "synthetically repaired"
                        }
                    ),
                })
            }
        }
    }
}

fn plan_sheets(
    count: usize,
    finish: Size,
    gap: Length,
    o: &ProductionOptions,
    issues: &mut Vec<PreflightIssue>,
) -> (
    Vec<PlannedPrinterPage>,
    Vec<PlannedPhysicalSheet>,
    usize,
    Option<usize>,
) {
    let folded = o.binding.uses_signatures();
    let capacity = if folded {
        o.arrangement.pages_per_sheet()
    } else {
        4
    };
    let padded = count.div_ceil(capacity) * capacity;
    let sheet_count = padded / capacity;
    let signatures = folded.then_some(sheet_count.div_ceil(o.sheets_per_signature));
    let (cols, rows) = if folded {
        o.arrangement.grid_dimensions()
    } else {
        (2, 1)
    };
    let width = finish.width * cols as f64 + gap * cols.saturating_sub(1) as f64;
    let height = finish.height * rows as f64 + gap * rows.saturating_sub(1) as f64;
    let reserve = reserve(o);
    if width + reserve.left + reserve.right > o.press_sheet.width
        || height + reserve.top + reserve.bottom > o.press_sheet.height
    {
        issues.push(block(None,&format!("layout plus bleed/mark envelope ({:.2} × {:.2} mm) does not fit the {:.2} × {:.2} mm press sheet",(width+reserve.left+reserve.right).mm(),(height+reserve.top+reserve.bottom).mm(),o.press_sheet.width.mm(),o.press_sheet.height.mm())))
    }
    let ox = (o.press_sheet.width - width) / 2.0;
    let oy = (o.press_sheet.height - height) / 2.0;
    let mut pages = Vec::new();
    let mut sheets = Vec::new();
    for sheet in 0..sheet_count {
        let (a, b) = if folded {
            signature_indices(sheet, count, o)
        } else {
            loose_indices(sheet, count, o.duplex_flip)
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
            gap,
            o,
        ));
        let back = if o.output == OutputPlan::Simplex {
            None
        } else {
            let n = pages.len();
            pages.push(make_face(
                sheet,
                SheetFace::Back,
                &b,
                cols,
                rows,
                ox,
                oy,
                finish,
                gap,
                o,
            ));
            Some(n)
        };
        sheets.push(PlannedPhysicalSheet {
            index: sheet,
            front,
            back,
            signature: signatures.map(|_| sheet / o.sheets_per_signature),
        });
    }
    (pages, sheets, padded - count, signatures)
}
fn signature_indices(
    sheet: usize,
    total: usize,
    o: &ProductionOptions,
) -> (Vec<Option<usize>>, Vec<Option<usize>>) {
    use crate::layout::{Rect as OldRect, SheetPosition, SheetSide, build_sheet_slots};
    use pdf_units::LeafMargins;
    let sig = sheet / o.sheets_per_signature;
    let p = SheetPosition {
        sheet_idx: sheet % o.sheets_per_signature,
        sheets_per_signature: o.sheets_per_signature,
        sig_start: sig * o.sheets_per_signature * o.arrangement.pages_per_sheet(),
    };
    let b = OldRect::new(0.0, 0.0, 100.0, 100.0);
    let m = LeafMargins {
        trim_allowance_mm: 0.0,
        ..LeafMargins::default()
    };
    let side = |s| {
        build_sheet_slots(o.arrangement, b, &m, p, total, s)
            .into_iter()
            .map(|x| x.source_page)
            .collect()
    };
    (side(SheetSide::Front), side(SheetSide::Back))
}
fn loose_indices(
    sheet: usize,
    total: usize,
    flip: FlipAxis,
) -> (Vec<Option<usize>>, Vec<Option<usize>>) {
    let s = sheet * 4;
    let g = |i| (i < total).then_some(i);
    (
        vec![g(s), g(s + 2)],
        match flip {
            FlipAxis::LongEdge => vec![g(s + 3), g(s + 1)],
            FlipAxis::ShortEdge => vec![g(s + 1), g(s + 3)],
        },
    )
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
    gap: Length,
    o: &ProductionOptions,
) -> PlannedPrinterPage {
    let mut placements = Vec::new();
    let mut trims = Vec::new();
    let mut bleeds = Vec::new();
    for (i, source) in indices.iter().enumerate() {
        let col = i % cols;
        let row = rows - 1 - i / cols;
        let x = ox + (finish.width + gap) * col as f64;
        let y = oy + (finish.height + gap) * row as f64;
        let trim = Rect::from_origin_size(Point::new(x, y), finish);
        let roles = edge_roles(col, cols, o.binding.uses_signatures());
        let req = logical_bleed(o.bleed.required, roles, o.bleed.crossover);
        let bleed = Rect::from_points(
            (x - req.left).points(),
            (y - req.bottom).points(),
            (x + finish.width + req.right).points(),
            (y + finish.height + req.top).points(),
        );
        let target = if matches!(
            o.scaling,
            ScalingPolicy::FitBleed | ScalingPolicy::FillBleed
        ) {
            bleed
        } else {
            trim
        };
        let (transform, scale) = placement_transform(finish, target, o.scaling, o.alignment);
        placements.push(PlannedPlacement {
            source_page: *source,
            trim_rect: trim,
            bleed_rect: bleed,
            clip_rect: target,
            transform,
            rotation_degrees: o.source_rotation.degrees(),
            edge_roles: roles,
            synthetic_bleed: o.bleed.repair != BleedRepair::None,
            scale_percent: scale,
            creep: Length::ZERO,
        });
        trims.extend(rect_lines(trim));
        bleeds.extend(rect_lines(bleed));
    }
    PlannedPrinterPage {
        physical_sheet: sheet,
        face,
        placements,
        fold_lines: Vec::new(),
        trim_lines: trims,
        bleed_lines: bleeds,
    }
}
fn edge_roles(col: usize, cols: usize, folded: bool) -> [EdgeRole; 4] {
    if !folded {
        return [EdgeRole::TrimCut; 4];
    }
    let mid = cols / 2;
    [
        EdgeRole::TrimCut,
        EdgeRole::TrimCut,
        if col == mid {
            EdgeRole::Spine
        } else {
            EdgeRole::TrimCut
        },
        if col + 1 == mid {
            EdgeRole::Spine
        } else {
            EdgeRole::TrimCut
        },
    ]
}
fn logical_bleed(i: Insets, r: [EdgeRole; 4], cross: Length) -> Insets {
    let f = |v, role| match role {
        EdgeRole::Fold | EdgeRole::Spine => Length::ZERO,
        EdgeRole::Crossover => cross,
        _ => v,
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
fn rect_lines(r: Rect) -> Vec<(Point, Point)> {
    let bl = r.min;
    let br = Point::new(r.max.x, r.min.y);
    let tr = r.max;
    let tl = Point::new(r.min.x, r.max.y);
    vec![(bl, br), (br, tr), (tr, tl), (tl, bl)]
}
fn reserve(o: &ProductionOptions) -> Insets {
    match o.press_margins {
        PressMargins::Manual(i) => i,
        PressMargins::Automatic => {
            let b = o.bleed.required;
            let mark = if o.marks.any() {
                let offset = match o.marks.offset {
                    MarkOffset::Automatic => {
                        Length::from_points(
                            [b.top, b.bottom, b.left, b.right]
                                .into_iter()
                                .map(Length::points)
                                .fold(0.0, f64::max),
                        ) + Length::from_mm(1.0)
                    }
                    MarkOffset::Custom(v) => v,
                };
                offset + o.marks.length
            } else {
                Length::ZERO
            };
            Insets {
                top: b.top + mark,
                bottom: b.bottom + mark,
                left: b.left + mark,
                right: b.right + mark,
            }
        }
    }
}
fn total_creep(o: &ProductionOptions) -> Length {
    match o.creep {
        CreepOptions::None => Length::ZERO,
        CreepOptions::ManualTotal { total, .. } => total,
        CreepOptions::CaliperEstimate { caliper, .. } => {
            caliper * (std::f64::consts::PI / 2.0) * o.sheets_per_signature.saturating_sub(1) as f64
        }
    }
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
    use lopdf::{Document, Object, dictionary};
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
        assert!(p.has_blocking_errors())
    }
    #[test]
    fn explicit_trim_with_bleed_passes() {
        let mut o = ProductionOptions::default();
        o.press_sheet = Size::from_mm(500.0, 500.0);
        let p = analyze_imposition(&[doc(true, 10.0)], &o).unwrap();
        assert!(!p.has_blocking_errors(), "{:?}", p.issues)
    }
    #[test]
    fn loose_leaves_have_mirrored_backs() {
        let mut o = ProductionOptions::default();
        o.finish_size = FinishSizeBasis::MediaBoxOverride;
        o.binding = BindingType::PerfectBinding;
        o.bleed.accept_insufficient = true;
        o.press_sheet = Size::from_mm(500.0, 500.0);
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
        )
    }
}
