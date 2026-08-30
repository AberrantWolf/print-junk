//! Authoritative production plan and structural preflight.

use crate::{BindingType, FlipAxis, ImposeError, PageArrangement, Result, Rotation};
use lopdf::Document;
use pdf_geometry::{BoxOrigin, PageGeometry, analyze_document};
use pdf_units::{AffineTransform, Insets, Length, Point, Rect, Size};

pub const PRODUCTION_CONFIG_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ImpositionJobOptions {
    pub version: u32,
    pub input_files: Vec<std::path::PathBuf>,
    pub production: ProductionOptions,
}

impl Default for ImpositionJobOptions {
    fn default() -> Self {
        Self {
            version: PRODUCTION_CONFIG_VERSION,
            input_files: Vec::new(),
            production: ProductionOptions::default(),
        }
    }
}

#[cfg(feature = "serde")]
impl ImpositionJobOptions {
    pub async fn load(path: impl AsRef<std::path::Path>) -> Result<Self> {
        let bytes = crate::async_fs::read(path).await?;
        let value: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|e| ImposeError::Config(format!("failed to parse configuration: {e}")))?;
        let version = value.get("version").and_then(serde_json::Value::as_u64);
        if version != Some(u64::from(PRODUCTION_CONFIG_VERSION)) {
            return Err(ImposeError::Config(format!(
                "legacy imposition configuration is not compatible; create a new version {PRODUCTION_CONFIG_VERSION} configuration and explicitly review finished size and bleed"
            )));
        }
        serde_json::from_value(value)
            .map_err(|e| ImposeError::Config(format!("failed to parse configuration: {e}")))
    }

    pub async fn save(&self, path: impl AsRef<std::path::Path>) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| ImposeError::Config(format!("failed to serialize configuration: {e}")))?;
        crate::async_fs::write(path, bytes).await?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum FinishSizeBasis {
    ExplicitTrimBox,
    CropBoxOverride,
    MediaBoxOverride,
    Custom(Size),
}
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ScalingPolicy {
    ActualSize,
    FitFinish,
    FillFinish,
    FitBleed,
    FillBleed,
    Custom { x_percent: f64, y_percent: f64 },
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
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
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BleedRepair {
    #[default]
    None,
    VectorMirror,
    RasterMirror,
    RasterRepeatEdge,
}
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RasterResolution(pub u16);
impl Default for RasterResolution {
    fn default() -> Self {
        Self(300)
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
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
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PageGap {
    #[default]
    AutomaticDoubleCut,
    Custom(Length),
    SingleCut,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum OutputPlan {
    #[default]
    DuplexInterleaved,
    SeparateFrontBack,
    Simplex,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CreepDirection {
    #[default]
    In,
    Out,
}
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CreepOptions {
    #[default]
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
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PressMargins {
    #[default]
    Automatic,
    Manual(Insets),
}
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MarkOffset {
    #[default]
    Automatic,
    Custom(Length),
}
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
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
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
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
            binding: BindingType::SaddleStitch,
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

pub fn group_preflight_issues(issues: &[PreflightIssue]) -> Vec<PreflightIssue> {
    let mut groups: Vec<(PreflightSeverity, String, Vec<usize>, usize)> = Vec::new();
    for issue in issues {
        if let Some((_, _, pages, unscoped_count)) =
            groups.iter_mut().find(|(severity, message, _, _)| {
                *severity == issue.severity && *message == issue.message
            })
        {
            if let Some(page) = issue.page {
                pages.push(page);
            } else {
                *unscoped_count += 1;
            }
        } else {
            groups.push((
                issue.severity,
                issue.message.clone(),
                issue.page.into_iter().collect(),
                usize::from(issue.page.is_none()),
            ));
        }
    }

    groups
        .into_iter()
        .map(|(severity, message, mut pages, unscoped_count)| {
            pages.sort_unstable();
            pages.dedup();
            let scope = if pages.len() > 12 {
                format!(
                    "{} pages ({}–{}): ",
                    pages.len(),
                    pages[0],
                    pages[pages.len() - 1]
                )
            } else if pages.len() > 1 {
                format!("Pages {} ({} pages): ", page_ranges(&pages), pages.len())
            } else if let Some(page) = pages.first() {
                format!("Page {page}: ")
            } else if unscoped_count > 1 {
                format!("{unscoped_count} occurrences: ")
            } else {
                String::new()
            };
            PreflightIssue {
                severity,
                page: None,
                message: format!("{scope}{message}"),
            }
        })
        .collect()
}

fn page_ranges(pages: &[usize]) -> String {
    let mut ranges = Vec::new();
    let mut start = pages[0];
    let mut end = start;
    for &page in &pages[1..] {
        if page == end + 1 {
            end = page;
        } else {
            ranges.push(format_page_range(start, end));
            start = page;
            end = page;
        }
    }
    ranges.push(format_page_range(start, end));
    ranges.join(", ")
}

fn format_page_range(start: usize, end: usize) -> String {
    if start == end {
        start.to_string()
    } else {
        format!("{start}–{end}")
    }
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
    pub source_reference_rect: Rect,
    pub source_bleed_rect: Rect,
    pub transform: AffineTransform,
    pub rotation_degrees: i32,
    pub edge_roles: [EdgeRole; 4],
    /// Top, bottom, left, and right source edges requiring synthetic repair.
    pub synthetic_bleed_edges: [bool; 4],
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
pub struct PageScaleStatistics {
    pub minimum: (f64, f64),
    pub maximum: (f64, f64),
}
#[derive(Debug, Clone, PartialEq)]
pub struct SourceBleedStatistics {
    /// One-based page numbers in the combined source job.
    pub pages: Vec<usize>,
    pub available: Insets,
    pub explicit_bleed_box: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct PlanStatistics {
    pub source_pages: usize,
    pub blank_pages: usize,
    pub physical_sheets: usize,
    pub printer_pages: usize,
    pub signatures: Option<usize>,
    pub maximum_creep: Length,
    pub scale: PageScaleStatistics,
    pub synthetic_bleed_pages: usize,
    pub synthetic_bleed_edges: usize,
    pub source_bleed: Vec<SourceBleedStatistics>,
}
#[derive(Debug, Clone)]
pub struct ImpositionPlan {
    pub options: ProductionOptions,
    pub sources: Vec<PlannedSourcePage>,
    pub finish_size: Size,
    pub effective_gap: Length,
    pub media_clearance: Insets,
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
                FinishSizeBasis::Custom(_) => geometry
                    .explicit_trim_box()
                    .unwrap_or(geometry.crop_box.rect),
            };
            let finish_rect = geometry.normalized_rect(raw);
            let bleed_rect = geometry.normalized_rect(geometry.bleed_box.rect);
            let available = rotate_insets(
                Insets {
                    top: bleed_rect.max.y - finish_rect.max.y,
                    bottom: finish_rect.min.y - bleed_rect.min.y,
                    left: finish_rect.min.x - bleed_rect.min.x,
                    right: bleed_rect.max.x - finish_rect.max.x,
                },
                options.source_rotation,
            );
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
    if options.bleed.crossover > effective_gap * 0.5 {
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
    let (printer_pages, physical_sheets, blank_pages, signatures, media_clearance) =
        plan_sheets(&sources, finish_size, effective_gap, options, &mut issues);
    for placement in printer_pages
        .iter()
        .flat_map(|printer_page| &printer_page.placements)
    {
        let Some(source_index) = placement.source_page else {
            continue;
        };
        let source = &sources[source_index];
        let effective_available = scaled_insets(source.available_bleed, placement.scale_percent);
        let required = Insets {
            top: placement.bleed_rect.max.y - placement.trim_rect.max.y,
            bottom: placement.trim_rect.min.y - placement.bleed_rect.min.y,
            left: placement.trim_rect.min.x - placement.bleed_rect.min.x,
            right: placement.bleed_rect.max.x - placement.trim_rect.max.x,
        };
        check_bleed(
            source.geometry.page_number,
            effective_available,
            required,
            options,
            &mut issues,
        );
    }
    let outputs = plan_outputs(options.output, &printer_pages);
    let maximum_creep = total_creep(options);
    let statistics = plan_statistics(
        &sources,
        &printer_pages,
        &physical_sheets,
        blank_pages,
        signatures,
        maximum_creep,
    );
    Ok(ImpositionPlan {
        options: options.clone(),
        sources,
        finish_size,
        effective_gap,
        media_clearance,
        printer_pages,
        physical_sheets,
        outputs,
        issues,
        statistics,
    })
}

fn plan_statistics(
    sources: &[PlannedSourcePage],
    printer_pages: &[PlannedPrinterPage],
    physical_sheets: &[PlannedPhysicalSheet],
    blank_pages: usize,
    signatures: Option<usize>,
    maximum_creep: Length,
) -> PlanStatistics {
    let mut minimum_scale = (f64::INFINITY, f64::INFINITY);
    let mut maximum_scale = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut synthetic_pages = vec![false; sources.len()];
    let mut synthetic_bleed_edges = 0;
    for placement in printer_pages
        .iter()
        .flat_map(|printer_page| &printer_page.placements)
    {
        let Some(source_page) = placement.source_page else {
            continue;
        };
        minimum_scale.0 = minimum_scale.0.min(placement.scale_percent.0);
        minimum_scale.1 = minimum_scale.1.min(placement.scale_percent.1);
        maximum_scale.0 = maximum_scale.0.max(placement.scale_percent.0);
        maximum_scale.1 = maximum_scale.1.max(placement.scale_percent.1);
        let repaired_edges = placement
            .synthetic_bleed_edges
            .iter()
            .filter(|enabled| **enabled)
            .count();
        synthetic_bleed_edges += repaired_edges;
        synthetic_pages[source_page] |= repaired_edges > 0;
    }
    if !minimum_scale.0.is_finite() {
        minimum_scale = (100.0, 100.0);
        maximum_scale = minimum_scale;
    }

    let mut source_bleed: Vec<SourceBleedStatistics> = Vec::new();
    for (source_index, source) in sources.iter().enumerate() {
        if let Some(group) = source_bleed.iter_mut().find(|group| {
            group.explicit_bleed_box == (source.geometry.bleed_box.origin == BoxOrigin::Explicit)
                && displayed_insets_match(group.available, source.available_bleed)
        }) {
            group.pages.push(source_index + 1);
        } else {
            source_bleed.push(SourceBleedStatistics {
                pages: vec![source_index + 1],
                available: source.available_bleed,
                explicit_bleed_box: source.geometry.bleed_box.origin == BoxOrigin::Explicit,
            });
        }
    }

    PlanStatistics {
        source_pages: sources.len(),
        blank_pages,
        physical_sheets: physical_sheets.len(),
        printer_pages: printer_pages.len(),
        signatures,
        maximum_creep,
        scale: PageScaleStatistics {
            minimum: minimum_scale,
            maximum: maximum_scale,
        },
        synthetic_bleed_pages: synthetic_pages
            .into_iter()
            .filter(|repaired| *repaired)
            .count(),
        synthetic_bleed_edges,
        source_bleed,
    }
}

fn displayed_insets_match(a: Insets, b: Insets) -> bool {
    const DISPLAY_TOLERANCE_MM: f64 = 0.005;
    (a.top.mm() - b.top.mm()).abs() < DISPLAY_TOLERANCE_MM
        && (a.bottom.mm() - b.bottom.mm()).abs() < DISPLAY_TOLERANCE_MM
        && (a.left.mm() - b.left.mm()).abs() < DISPLAY_TOLERANCE_MM
        && (a.right.mm() - b.right.mm()).abs() < DISPLAY_TOLERANCE_MM
}

pub fn summarize_pages(pages: &[usize], total_pages: usize) -> String {
    if pages.is_empty() {
        "No pages".into()
    } else if pages.len() == total_pages && pages.iter().copied().eq(1..=total_pages) {
        format!("All {total_pages} pages")
    } else if pages.len() > 12 {
        format!(
            "{} pages ({}–{})",
            pages.len(),
            pages[0],
            pages[pages.len() - 1]
        )
    } else if pages.len() == 1 {
        format!("Page {}", pages[0])
    } else {
        format!("Pages {}", page_ranges(pages))
    }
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
    if let FinishSizeBasis::Custom(size) = o.finish_size
        && !size.is_valid()
    {
        return Err(ImposeError::Config(
            "custom finished size must be finite and positive".into(),
        ));
    }
    let non_negative = |value: Length| value.is_finite() && value >= Length::ZERO;
    if !non_negative(o.bleed.crossover) {
        return Err(ImposeError::Config(
            "bleed between pages must be finite and non-negative".into(),
        ));
    }
    if let PageGap::Custom(gap) = o.page_gap
        && !non_negative(gap)
    {
        return Err(ImposeError::Config(
            "custom page gap must be finite and non-negative".into(),
        ));
    }
    if let PressMargins::Manual(margins) = o.press_margins
        && !margins.is_non_negative_finite()
    {
        return Err(ImposeError::Config(
            "press margins must be finite and non-negative".into(),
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
    if o.marks.any()
        && (!o.marks.weight.is_finite()
            || o.marks.weight <= Length::ZERO
            || !o.marks.length.is_finite()
            || o.marks.length <= Length::ZERO
            || matches!(o.marks.offset, MarkOffset::Custom(v) if !non_negative(v)))
    {
        return Err(ImposeError::Config(
            "mark weight must be positive and mark length/offset finite and non-negative".into(),
        ));
    }
    if o.marks.trim
        && let MarkOffset::Custom(offset) = o.marks.offset
    {
        let largest_bleed = [
            o.bleed.required.top,
            o.bleed.required.bottom,
            o.bleed.required.left,
            o.bleed.required.right,
        ]
        .into_iter()
        .max_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        .unwrap_or(Length::ZERO);
        if offset < largest_bleed {
            return Err(ImposeError::Config(format!(
                "custom trim-mark offset must be at least {:.2} mm so marks do not enter bleed",
                largest_bleed.mm()
            )));
        }
    }
    let creep_is_valid = match o.creep {
        CreepOptions::None => true,
        CreepOptions::ManualTotal { total, .. } => non_negative(total),
        CreepOptions::CaliperEstimate { caliper, .. } => non_negative(caliper),
    };
    if !creep_is_valid {
        return Err(ImposeError::Config(
            "creep and caliper values must be finite and non-negative".into(),
        ));
    }
    if !(72..=2400).contains(&o.bleed.raster_resolution.0) {
        return Err(ImposeError::Config(
            "raster bleed resolution must be between 72 and 2400 ppi".into(),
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
fn check_bleed(
    page: usize,
    a: Insets,
    required: Insets,
    o: &ProductionOptions,
    issues: &mut Vec<PreflightIssue>,
) {
    for (name, got, need) in [
        ("top", a.top, required.top),
        ("bottom", a.bottom, required.bottom),
        ("inside", a.left, required.left),
        ("outside", a.right, required.right),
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
                ));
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
                });
            }
        }
    }
}
fn scaled_insets(insets: Insets, scale_percent: (f64, f64)) -> Insets {
    Insets {
        top: insets.top * (scale_percent.1 / 100.0),
        bottom: insets.bottom * (scale_percent.1 / 100.0),
        left: insets.left * (scale_percent.0 / 100.0),
        right: insets.right * (scale_percent.0 / 100.0),
    }
}

fn plan_sheets(
    sources: &[PlannedSourcePage],
    finish: Size,
    gap: Length,
    o: &ProductionOptions,
    issues: &mut Vec<PreflightIssue>,
) -> (
    Vec<PlannedPrinterPage>,
    Vec<PlannedPhysicalSheet>,
    usize,
    Option<usize>,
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
    let padded = count.div_ceil(capacity) * capacity;
    let sheet_count = padded / capacity;
    let signatures = folded.then_some(sheet_count.div_ceil(o.sheets_per_signature));
    let (cols, rows) = if folded {
        o.arrangement.grid_dimensions()
    } else {
        (2, 1)
    };
    let inter_column_gap = if folded { Length::ZERO } else { gap };
    let inter_row_gap = if folded { Length::ZERO } else { gap };
    let width = finish.width * cols as f64 + inter_column_gap * cols.saturating_sub(1) as f64;
    let height = finish.height * rows as f64 + inter_row_gap * rows.saturating_sub(1) as f64;
    let reserve = reserve(o);
    if width + reserve.left + reserve.right > o.press_sheet.width
        || height + reserve.top + reserve.bottom > o.press_sheet.height
    {
        issues.push(block(None,&format!("layout plus bleed/mark envelope ({:.2} × {:.2} mm) does not fit the {:.2} × {:.2} mm press sheet",(width+reserve.left+reserve.right).mm(),(height+reserve.top+reserve.bottom).mm(),o.press_sheet.width.mm(),o.press_sheet.height.mm())));
    }
    let ox = (o.press_sheet.width - width) / 2.0;
    let oy = (o.press_sheet.height - height) / 2.0;
    let media_clearance = Insets {
        top: o.press_sheet.height - (oy + height + reserve.top),
        bottom: oy - reserve.bottom,
        left: ox - reserve.left,
        right: o.press_sheet.width - (ox + width + reserve.right),
    };
    let mut pages = Vec::new();
    let mut sheets = Vec::new();
    for sheet in 0..sheet_count {
        let (a, b) = if folded {
            signature_indices(sheet, count, o)
        } else if o.output == OutputPlan::Simplex {
            simplex_indices(sheet, count)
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
            if folded { Length::ZERO } else { gap },
            o,
            sources,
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
                if folded { Length::ZERO } else { gap },
                o,
                sources,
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
    (pages, sheets, padded - count, signatures, media_clearance)
}
fn signature_indices(
    sheet: usize,
    total: usize,
    o: &ProductionOptions,
) -> (Vec<Option<usize>>, Vec<Option<usize>>) {
    let sig = sheet / o.sheets_per_signature;
    let sheet_index = sheet % o.sheets_per_signature;
    let pages_per_sheet = o.arrangement.pages_per_sheet();
    let half = pages_per_sheet / 2;
    let signature_start = sig * o.sheets_per_signature * pages_per_sheet;
    let remap: Vec<_> = (0..pages_per_sheet)
        .map(|index| {
            if index < half {
                sheet_index * half + index
            } else {
                o.sheets_per_signature * pages_per_sheet - (sheet_index + 1) * half + (index - half)
            }
        })
        .collect();
    let (front, long_edge_back): (Vec<usize>, Vec<usize>) = match o.arrangement {
        PageArrangement::Folio => (vec![3, 0], vec![1, 2]),
        PageArrangement::Quarto => (vec![0, 7, 3, 4], vec![1, 6, 2, 5]),
        PageArrangement::Octavo => (
            vec![15, 0, 1, 14, 13, 2, 3, 12],
            vec![7, 8, 9, 6, 5, 10, 11, 4],
        ),
    };
    let back = match o.duplex_flip {
        FlipAxis::LongEdge => long_edge_back,
        FlipAxis::ShortEdge => long_edge_back.into_iter().rev().collect(),
    };
    let map = |order: Vec<usize>| {
        order
            .into_iter()
            .map(|index| {
                let absolute = signature_start + remap[index];
                (absolute < total).then_some(absolute)
            })
            .collect()
    };
    (map(front), map(back))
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
    gap: Length,
    o: &ProductionOptions,
    sources: &[PlannedSourcePage],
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
        let mut source_size = source_reference_rect.size();
        if matches!(
            o.source_rotation,
            Rotation::Clockwise90 | Rotation::Clockwise270
        ) {
            source_size = Size::new(source_size.height, source_size.width);
        }
        let (mut transform, scale) =
            placement_transform(source_size, target, o.scaling, o.alignment);
        let creep = placement_creep(sheet, roles, o);
        let creep_sign = if roles[2] == EdgeRole::Spine {
            1.0
        } else if roles[3] == EdgeRole::Spine {
            -1.0
        } else {
            0.0
        };
        let available = source_page.map_or(Insets::uniform(Length::ZERO), |source| {
            scaled_insets(source.available_bleed, scale)
        });
        let synthetic_bleed_edges = [
            available.top < req.top,
            available.bottom < req.bottom,
            available.left < req.left,
            available.right < req.right,
        ]
        .map(|short| short && o.bleed.repair != BleedRepair::None);
        transform = transform.then(AffineTransform::translate(creep.points() * creep_sign, 0.0));
        placements.push(PlannedPlacement {
            source_page: *source,
            trim_rect: trim,
            bleed_rect: bleed,
            clip_rect: bleed,
            source_reference_rect,
            source_bleed_rect,
            transform,
            rotation_degrees: o.source_rotation.degrees(),
            edge_roles: roles,
            synthetic_bleed_edges,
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
    let fold_lines =
        planned_fold_lines(ox, oy, finish, gap, cols, rows, o.binding.uses_signatures());
    PlannedPrinterPage {
        physical_sheet: sheet,
        face,
        placements,
        fold_lines,
        trim_lines: trims,
        bleed_lines: bleeds,
    }
}
fn rotate_insets(insets: Insets, rotation: Rotation) -> Insets {
    match rotation {
        Rotation::None => insets,
        Rotation::Clockwise90 => Insets {
            top: insets.left,
            bottom: insets.right,
            left: insets.bottom,
            right: insets.top,
        },
        Rotation::Clockwise180 => Insets {
            top: insets.bottom,
            bottom: insets.top,
            left: insets.right,
            right: insets.left,
        },
        Rotation::Clockwise270 => Insets {
            top: insets.right,
            bottom: insets.left,
            left: insets.top,
            right: insets.bottom,
        },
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
            EdgeRole::Fold
        } else {
            EdgeRole::TrimCut
        },
        if row > 0 {
            EdgeRole::Fold
        } else {
            EdgeRole::TrimCut
        },
        if col == mid {
            EdgeRole::Spine
        } else if col > 0 {
            EdgeRole::Fold
        } else {
            EdgeRole::TrimCut
        },
        if col + 1 == mid {
            EdgeRole::Spine
        } else if col + 1 < cols {
            EdgeRole::Fold
        } else {
            EdgeRole::TrimCut
        },
    ]
}

fn placement_creep(sheet: usize, roles: [EdgeRole; 4], o: &ProductionOptions) -> Length {
    if !o.binding.uses_signatures()
        || o.sheets_per_signature <= 1
        || !roles.contains(&EdgeRole::Spine)
    {
        return Length::ZERO;
    }
    let depth = sheet % o.sheets_per_signature;
    let spread_creep = total_creep(o) * (depth as f64 / (o.sheets_per_signature - 1) as f64);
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
    gap: Length,
    cols: usize,
    rows: usize,
    folded: bool,
) -> Vec<(Point, Point)> {
    if !folded {
        return Vec::new();
    }
    let width = finish.width * cols as f64 + gap * cols.saturating_sub(1) as f64;
    let height = finish.height * rows as f64 + gap * rows.saturating_sub(1) as f64;
    let mut lines = Vec::new();
    for col in 1..cols {
        let x = ox + finish.width * col as f64 + gap * (col - 1) as f64;
        lines.push((Point::new(x, oy), Point::new(x, oy + height)));
    }
    for row in 1..rows {
        let y = oy + finish.height * row as f64 + gap * (row - 1) as f64;
        lines.push((Point::new(ox, y), Point::new(ox + width, y)));
    }
    lines
}
fn logical_bleed(i: Insets, r: [EdgeRole; 4], cross: Length) -> Insets {
    let f = |v, role| match role {
        EdgeRole::Fold | EdgeRole::Spine => Length::ZERO,
        EdgeRole::Crossover => cross,
        EdgeRole::TrimCut => v,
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
    let cut =
        |index| enabled[index] && matches!(roles[index], EdgeRole::TrimCut | EdgeRole::Crossover);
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
                top: if mark > b.top { mark } else { b.top },
                bottom: if mark > b.bottom { mark } else { b.bottom },
                left: if mark > b.left { mark } else { b.left },
                right: if mark > b.right { mark } else { b.right },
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
        assert!(p.has_blocking_errors());
    }

    #[test]
    fn large_preflight_groups_do_not_dump_every_page_number() {
        let issues = (1..=30)
            .step_by(2)
            .map(|page| PreflightIssue {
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
            sheets_per_signature: 3,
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
    fn folds_are_clipped_without_bleed_or_page_gap() {
        let mut o = ProductionOptions {
            arrangement: PageArrangement::Quarto,
            press_sheet: Size::from_mm(500.0, 500.0),
            ..ProductionOptions::default()
        };
        o.bleed.accept_insufficient = true;
        let documents = (0..8).map(|_| doc(true, 10.0)).collect::<Vec<_>>();
        let plan = analyze_imposition(&documents, &o).unwrap();
        let page = &plan.printer_pages[0];
        assert_eq!(page.fold_lines.len(), 2);
        assert_eq!(page.trim_lines.len(), 8);
        assert_eq!(page.bleed_lines.len(), 8);
        for placement in &page.placements {
            for (index, role) in placement.edge_roles.iter().enumerate() {
                if matches!(role, EdgeRole::Fold | EdgeRole::Spine) {
                    let trim = placement.trim_rect;
                    let bleed = placement.bleed_rect;
                    assert!(match index {
                        0 => trim.max.y == bleed.max.y,
                        1 => trim.min.y == bleed.min.y,
                        2 => trim.min.x == bleed.min.x,
                        _ => trim.max.x == bleed.max.x,
                    });
                }
            }
        }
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
            sheets_per_signature: 1,
            duplex_flip: FlipAxis::LongEdge,
            ..ProductionOptions::default()
        };
        let (_, long_back) = signature_indices(0, 8, &options);
        options.duplex_flip = FlipAxis::ShortEdge;
        let (_, short_back) = signature_indices(0, 8, &options);
        assert_eq!(long_back, vec![Some(1), Some(6), Some(2), Some(5)]);
        assert_eq!(short_back, vec![Some(5), Some(2), Some(6), Some(1)]);
    }

    #[test]
    fn standard_octavo_map_matches_the_physical_dummy_signature() {
        let options = ProductionOptions {
            arrangement: PageArrangement::Octavo,
            sheets_per_signature: 1,
            ..ProductionOptions::default()
        };
        let (front, back) = signature_indices(0, 16, &options);
        assert_eq!(
            front,
            vec![
                Some(15),
                Some(0),
                Some(1),
                Some(14),
                Some(13),
                Some(2),
                Some(3),
                Some(12)
            ]
        );
        assert_eq!(
            back,
            vec![
                Some(7),
                Some(8),
                Some(9),
                Some(6),
                Some(5),
                Some(10),
                Some(11),
                Some(4)
            ]
        );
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
}
