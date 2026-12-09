use crate::{
    BindingType, DuplexCalibration, FlipAxis, ImposeError, PageArrangement,
    PressSheetOrientationMode, Result, Rotation, SignatureOptions,
};
use pdf_units::{Insets, Length, Size};

#[cfg(feature = "serde")]
mod legacy;
#[cfg(feature = "serde")]
pub use legacy::LegacyImpositionJobV2;

pub const PRODUCTION_CONFIG_VERSION: u32 = 3;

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
        let mut value: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|e| ImposeError::Config(format!("failed to parse configuration: {e}")))?;
        let version = value.get("version").and_then(serde_json::Value::as_u64);
        if version == Some(2) {
            migrate_v2_production(&mut value["production"])?;
            value["version"] = PRODUCTION_CONFIG_VERSION.into();
        } else if version != Some(u64::from(PRODUCTION_CONFIG_VERSION)) {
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
    #[cfg_attr(
        feature = "serde",
        serde(default = "legacy_press_sheet_orientation_mode")
    )]
    pub press_sheet_orientation: PressSheetOrientationMode,
    pub press_margins: PressMargins,
    pub output: OutputPlan,
    pub duplex_flip: FlipAxis,
    #[cfg_attr(feature = "serde", serde(default))]
    pub duplex_calibration: DuplexCalibration,
    pub binding: BindingType,
    pub arrangement: PageArrangement,
    pub signatures: SignatureOptions,
    #[cfg_attr(feature = "serde", serde(default))]
    pub press_margins_need_review: bool,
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
            press_sheet_orientation: PressSheetOrientationMode::Automatic,
            press_margins: PressMargins::Automatic,
            output: OutputPlan::DuplexInterleaved,
            duplex_flip: FlipAxis::LongEdge,
            duplex_calibration: DuplexCalibration::ZERO,
            binding: BindingType::SaddleStitch,
            arrangement: PageArrangement::Folio,
            signatures: SignatureOptions::default(),
            press_margins_need_review: false,
            source_rotation: Rotation::None,
            creep: CreepOptions::None,
            marks: ProductionMarks::default(),
        }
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
