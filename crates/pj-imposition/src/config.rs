use crate::{
    BindingDirection, BindingType, DuplexCalibration, FlatArrangement, FlipAxis, ImposeError,
    PageArrangement, PressSheetOrientationMode, Result, Rotation, SignatureOptions,
    SpreadSplitMode,
};
use pj_units::{Insets, Length, Size};

#[cfg(feature = "serde")]
mod legacy;
#[cfg(feature = "serde")]
pub use legacy::LegacyImpositionJobV2;

pub const PRODUCTION_CONFIG_VERSION: u32 = 4;

/// Per-source PDF page selection, cover exclusion, spread splitting, and margin crop.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct SourcePageSpec {
    /// Optional 1-based page selection (e.g. `"2-120"`, `"1,3,5-10"`). Empty selects all pages.
    pub page_range: String,
    /// Exclude page 1 of this PDF (typically a front cover printed separately).
    pub skip_first_page: bool,
    /// Exclude the last page of this PDF (typically a back cover).
    pub skip_last_page: bool,
    /// Split wide 2-up reader-spread scans into individual book pages.
    pub split_spreads: SpreadSplitMode,
    /// Shave excessive outer whitespace off source pages before scaling/placement.
    pub trim_whitespace: Insets,
}

impl SourcePageSpec {
    pub fn is_default(&self) -> bool {
        self.page_range.trim().is_empty()
            && !self.skip_first_page
            && !self.skip_last_page
            && self.split_spreads == SpreadSplitMode::Off
            && self.trim_whitespace == Insets::default()
    }
}

/// Partial export filter applied *after* full-book planning so test proofs and
/// paper-jam reprints preserve exact signature balancing, creep, and collation marks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ExportScope {
    #[default]
    All,
    /// 1-based signature numbers (e.g. `vec![1]` for a Signature 1 test proof).
    Signatures(Vec<usize>),
    /// 1-based physical sheet numbers (e.g. `vec![19, 20]` to reprint jammed sheets).
    PhysicalSheets(Vec<usize>),
}

/// Parse a human 1-based range string like `"1"`, `"2-10"`, `"1, 4-6, 9-"`.
pub fn parse_one_based_ranges(spec: &str, max_inclusive: usize) -> Result<Vec<usize>> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Ok((1..=max_inclusive).collect());
    }
    if max_inclusive == 0 {
        return Ok(Vec::new());
    }
    let mut selected = Vec::new();
    for token in trimmed.split(',') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        if let Some((start_str, end_str)) = token.split_once('-').or_else(|| token.split_once('–'))
        {
            let start = if start_str.trim().is_empty() {
                1
            } else {
                start_str
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| ImposeError::Config(format!("invalid range start in '{token}'")))?
            };
            let end = if end_str.trim().is_empty() {
                max_inclusive
            } else {
                end_str
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| ImposeError::Config(format!("invalid range end in '{token}'")))?
            };
            if start == 0 || end == 0 || start > end {
                return Err(ImposeError::Config(format!(
                    "page/sheet range '{token}' must be 1-based with start <= end"
                )));
            }
            for item in start..=end.min(max_inclusive) {
                if item <= max_inclusive && !selected.contains(&item) {
                    selected.push(item);
                }
            }
        } else {
            let single = token.parse::<usize>().map_err(|_| {
                ImposeError::Config(format!("invalid number '{token}' in range specification"))
            })?;
            if single == 0 {
                return Err(ImposeError::Config(
                    "page and sheet numbers are 1-based (cannot be 0)".into(),
                ));
            }
            if single <= max_inclusive && !selected.contains(&single) {
                selected.push(single);
            }
        }
    }
    Ok(selected)
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ImpositionJobOptions {
    pub version: u32,
    pub input_files: Vec<std::path::PathBuf>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub source_specs: Vec<SourcePageSpec>,
    pub production: ProductionOptions,
}

impl Default for ImpositionJobOptions {
    fn default() -> Self {
        Self {
            version: PRODUCTION_CONFIG_VERSION,
            input_files: Vec::new(),
            source_specs: Vec::new(),
            production: ProductionOptions::default(),
        }
    }
}

impl ImpositionJobOptions {
    pub fn spec_for(&self, index: usize) -> SourcePageSpec {
        self.source_specs.get(index).cloned().unwrap_or_default()
    }

    pub fn spec_for_mut(&mut self, index: usize) -> &mut SourcePageSpec {
        if self.source_specs.len() <= index {
            self.source_specs
                .resize_with(index + 1, SourcePageSpec::default);
        }
        &mut self.source_specs[index]
    }

    pub fn sync_specs_len(&mut self) {
        self.source_specs
            .resize_with(self.input_files.len(), SourcePageSpec::default);
    }
}

#[cfg(feature = "serde")]
impl ImpositionJobOptions {
    pub async fn load(path: impl AsRef<std::path::Path>) -> Result<Self> {
        let bytes = crate::async_fs::read(path).await?;
        Self::from_json_bytes(&bytes)
    }

    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self> {
        let mut value: serde_json::Value = serde_json::from_slice(bytes)
            .map_err(|e| ImposeError::Config(format!("failed to parse configuration: {e}")))?;
        let version = value.get("version").and_then(serde_json::Value::as_u64);
        match version {
            Some(2) => {
                migrate_v2_production(&mut value["production"])?;
                value["version"] = PRODUCTION_CONFIG_VERSION.into();
            }
            Some(3) => {
                // v3 explicit BleedOptions did not carry `auto_detect`; keep its explicit required bleed.
                if let Some(bleed) = value
                    .get_mut("production")
                    .and_then(|p| p.get_mut("bleed"))
                    .and_then(serde_json::Value::as_object_mut)
                {
                    bleed
                        .entry("auto_detect")
                        .or_insert(serde_json::Value::Bool(false));
                }
                value["version"] = PRODUCTION_CONFIG_VERSION.into();
            }
            Some(v) if v == u64::from(PRODUCTION_CONFIG_VERSION) => {}
            _ => {
                return Err(ImposeError::Config(format!(
                    "legacy imposition configuration is not compatible; create a new version {PRODUCTION_CONFIG_VERSION} configuration and explicitly review finished size and bleed"
                )));
            }
        }
        let mut loaded: Self = serde_json::from_value(value)
            .map_err(|e| ImposeError::Config(format!("failed to parse configuration: {e}")))?;
        loaded.sync_specs_len();
        Ok(loaded)
    }

    pub async fn save(&self, path: impl AsRef<std::path::Path>) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| ImposeError::Config(format!("failed to serialize configuration: {e}")))?;
        crate::async_fs::write(path, bytes).await?;
        Ok(())
    }
}

/// Upgrade before deserializing: older jobs must never inherit new defaults.
#[cfg(feature = "serde")]
pub fn migrate_v2_production(value: &mut serde_json::Value) -> Result<()> {
    let legacy: legacy::LegacyProductionV2 =
        serde_json::from_value(value.clone()).map_err(|error| {
            ImposeError::Config(format!("invalid version 2 production settings: {error}"))
        })?;
    *value = serde_json::to_value(legacy.migrate()?).map_err(|error| {
        ImposeError::Config(format!("could not migrate production settings: {error}"))
    })?;
    Ok(())
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum FinishSizeBasis {
    /// Shop-foreman default: cascade `Explicit TrimBox → distinct CropBox → MediaBox`
    /// and normalize to the modal body page size.
    #[default]
    Auto,
    /// Derive the exact maximum finished trim size from the destination press sheet,
    /// non-printable margins, arrangement grid, fold/cut gaps, bleed, and active marks.
    FitSheet {
        /// When `true`, shrinks one axis of the derived cell so the finished trim
        /// matches the source page's aspect ratio without adding whitespace bars.
        preserve_aspect: bool,
    },
    /// Strict commercial prepress mode: block if any page lacks an explicit `/TrimBox`.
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
    /// Anchor vertically centered and flush against the spine/gutter margin so
    /// inner margins stay uniform across pages of slightly different widths.
    SpineCenter,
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
    /// When `true` (default), inspects source PDF boxes: if an explicit `TrimBox`
    /// has ≥ 1.0 mm of supplied bleed overshoot, preserves up to `required`
    /// (default 3.0 mm); otherwise treats the book as a 0.0 mm white-margin job.
    #[cfg_attr(feature = "serde", serde(default))]
    pub auto_detect: bool,
    pub required: Insets,
    pub repair: BleedRepair,
    pub raster_resolution: RasterResolution,
    pub accept_insufficient: bool,
    pub crossover: Length,
}

impl Default for BleedOptions {
    fn default() -> Self {
        Self {
            auto_detect: true,
            required: Insets::uniform(Length::from_mm(3.0)),
            repair: BleedRepair::None,
            raster_resolution: RasterResolution::default(),
            accept_insufficient: false,
            crossover: Length::ZERO,
        }
    }
}

impl BleedOptions {
    /// Explicit commercial 3 mm bleed requirement (disables auto-zeroing).
    pub fn explicit_three_mm() -> Self {
        Self {
            auto_detect: false,
            ..Self::default()
        }
    }

    /// Explicit 0 mm white-margin book setting.
    pub fn zero() -> Self {
        Self {
            auto_detect: false,
            required: Insets::uniform(Length::ZERO),
            ..Self::default()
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
    /// Micro sheet/signature ID label printed strictly in outside waste clearance.
    #[cfg_attr(feature = "serde", serde(default))]
    pub sheet_slugs: bool,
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
            sheet_slugs: false,
            weight: Length::from_points(0.25),
            length: Length::from_mm(5.0),
            gray: 0.0,
            offset: MarkOffset::Automatic,
        }
    }
}

impl ProductionMarks {
    pub fn any(self) -> bool {
        self.trim
            || self.bleed
            || self.fold
            || self.registration
            || self.sewing
            || self.collation
            || self.sheet_slugs
    }

    pub fn has_outer_marks(self) -> bool {
        self.trim || self.bleed || self.fold || self.registration
    }

    pub fn bindery_essentials(binding: BindingType) -> Self {
        Self {
            fold: binding.uses_signatures(),
            collation: binding.uses_multiple_signatures(),
            sewing: matches!(binding, BindingType::SewnCase | BindingType::SaddleStitch),
            sheet_slugs: true,
            ..Self::default()
        }
    }

    pub fn full_guillotine(binding: BindingType) -> Self {
        Self {
            trim: true,
            fold: binding.uses_signatures(),
            registration: true,
            collation: binding.uses_multiple_signatures(),
            sewing: matches!(binding, BindingType::SewnCase | BindingType::SaddleStitch),
            sheet_slugs: true,
            ..Self::default()
        }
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
    #[cfg_attr(
        feature = "serde",
        serde(default = "legacy_press_sheet_orientation_mode")
    )]
    pub press_sheet_orientation: PressSheetOrientationMode,
    pub press_margins: PressMargins,
    pub output: OutputPlan,
    #[cfg_attr(feature = "serde", serde(default))]
    pub reverse_backs: bool,
    pub duplex_flip: FlipAxis,
    #[cfg_attr(feature = "serde", serde(default))]
    pub duplex_calibration: DuplexCalibration,
    pub binding: BindingType,
    #[cfg_attr(feature = "serde", serde(default))]
    pub direction: BindingDirection,
    pub arrangement: PageArrangement,
    #[cfg_attr(feature = "serde", serde(default))]
    pub flat_arrangement: FlatArrangement,
    pub signatures: SignatureOptions,
    /// Extra inner binding gutter reserved on the spine side of every page cell.
    #[cfg_attr(feature = "serde", serde(default))]
    pub spine_gutter: Length,
    /// Blank endpaper protection leaves (2 blank book pages each) added before Page 1.
    #[cfg_attr(feature = "serde", serde(default))]
    pub front_flyleaves: usize,
    /// Blank endpaper protection leaves (2 blank book pages each) added after the final page.
    #[cfg_attr(feature = "serde", serde(default))]
    pub back_flyleaves: usize,
    /// 1-based content page indices before which a single blank page is inserted (for Recto parity).
    #[cfg_attr(feature = "serde", serde(default))]
    pub blank_pages_before: Vec<usize>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub press_margins_need_review: bool,
    pub source_rotation: Rotation,
    pub creep: CreepOptions,
    pub marks: ProductionMarks,
}

impl Default for ProductionOptions {
    fn default() -> Self {
        Self {
            finish_size: FinishSizeBasis::Auto,
            scaling: ScalingPolicy::ActualSize,
            alignment: PageAlignment::Center,
            bleed: BleedOptions::default(),
            page_gap: PageGap::default(),
            // Default to A4 landscape (297 × 210 mm), fitting 2×A5 at 100% out of the box;
            // GUI and CLI PrinterProfiles override this with the active printer's paper.
            press_sheet: Size::from_mm(297.0, 210.0),
            press_sheet_orientation: PressSheetOrientationMode::Automatic,
            press_margins: PressMargins::Automatic,
            output: OutputPlan::DuplexInterleaved,
            reverse_backs: false,
            duplex_flip: FlipAxis::LongEdge,
            duplex_calibration: DuplexCalibration::ZERO,
            binding: BindingType::SaddleStitch,
            direction: BindingDirection::LeftToRight,
            arrangement: PageArrangement::Folio,
            flat_arrangement: FlatArrangement::TwoUpCutAndStack,
            signatures: SignatureOptions::default(),
            spine_gutter: Length::ZERO,
            front_flyleaves: 0,
            back_flyleaves: 0,
            blank_pages_before: Vec::new(),
            press_margins_need_review: false,
            source_rotation: Rotation::None,
            creep: CreepOptions::None,
            marks: ProductionMarks::default(),
        }
    }
}

impl ProductionOptions {
    /// Apply a shared `PrinterProfile`'s physical sheet, unprintable margins,
    /// duplex flip, calibration, and manual-duplex reverse-backs preference.
    pub fn apply_printer_profile(&mut self, profile: &pj_units::PrinterProfile) {
        self.press_sheet = profile.sheet_size();
        self.press_sheet_orientation = PressSheetOrientationMode::Automatic;
        self.press_margins = if profile.unprintable_margins == Insets::default() {
            PressMargins::Automatic
        } else {
            PressMargins::Manual(profile.unprintable_margins)
        };
        self.duplex_flip = profile.duplex_flip;
        self.duplex_calibration = profile.duplex_calibration;
        self.reverse_backs = !profile.auto_duplex && profile.manual_duplex_reverse_backs;
    }
}

#[cfg(feature = "serde")]
fn legacy_press_sheet_orientation_mode() -> PressSheetOrientationMode {
    PressSheetOrientationMode::Manual
}

pub(crate) fn validate_options(o: &ProductionOptions) -> Result<()> {
    if !o.press_sheet.is_valid() {
        return Err(ImposeError::Config(
            "press sheet dimensions must be finite and positive".into(),
        ));
    }
    o.signatures.validate()?;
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
    if !non_negative(o.spine_gutter) {
        return Err(ImposeError::Config(
            "spine gutter must be finite and non-negative".into(),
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
        && !o.bleed.auto_detect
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
    if !o.duplex_calibration.is_finite() {
        return Err(ImposeError::Config(
            "duplex calibration offsets must be finite".into(),
        ));
    }
    if !(72..=2400).contains(&o.bleed.raster_resolution.0) {
        return Err(ImposeError::Config(
            "raster bleed resolution must be between 72 and 2400 ppi".into(),
        ));
    }
    Ok(())
}
