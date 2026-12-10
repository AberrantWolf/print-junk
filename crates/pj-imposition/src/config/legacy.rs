//! Frozen version-2 schema. Never deserialize old jobs using new defaults.
use super::{
    BindingDirection, BindingType, BleedOptions, CreepOptions, FinishSizeBasis, FlatArrangement,
    FlipAxis, ImposeError, ImpositionJobOptions, OutputPlan, PRODUCTION_CONFIG_VERSION,
    PageAlignment, PageArrangement, PageGap, PressMargins, PressSheetOrientationMode,
    ProductionMarks, ProductionOptions, Result, Rotation, ScalingPolicy, SignatureOptions, Size,
    SourcePageSpec, legacy_press_sheet_orientation_mode,
};
use pj_units::Length;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct LegacyImpositionJobV2 {
    pub version: u32,
    pub input_files: Vec<std::path::PathBuf>,
    pub production: LegacyProductionV2,
}

impl LegacyImpositionJobV2 {
    pub fn migrate(self) -> Result<ImpositionJobOptions> {
        if self.version != 2 {
            return Err(ImposeError::Config(
                "unsupported legacy imposition schema; open and resave in its originating version"
                    .into(),
            ));
        }
        let source_specs = vec![SourcePageSpec::default(); self.input_files.len()];
        Ok(ImpositionJobOptions {
            version: PRODUCTION_CONFIG_VERSION,
            input_files: self.input_files,
            source_specs,
            production: self.production.migrate()?,
        })
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct LegacyProductionV2 {
    finish_size: FinishSizeBasis,
    scaling: ScalingPolicy,
    alignment: PageAlignment,
    bleed: BleedOptions,
    page_gap: PageGap,
    press_sheet: Size,
    #[serde(default = "legacy_press_sheet_orientation_mode")]
    press_sheet_orientation: PressSheetOrientationMode,
    press_margins: PressMargins,
    output: OutputPlan,
    duplex_flip: FlipAxis,
    binding: BindingType,
    arrangement: PageArrangement,
    sheets_per_signature: usize,
    source_rotation: Rotation,
    creep: CreepOptions,
    marks: ProductionMarks,
}

impl LegacyProductionV2 {
    pub(super) fn migrate(self) -> Result<ProductionOptions> {
        let signatures = SignatureOptions {
            policy: crate::SignaturePolicy::PadToSize,
            maximum_sheets: self.sheets_per_signature,
            minimum_sheets: None,
            last_signatures: None,
        };
        signatures.validate()?;
        let mut bleed = self.bleed;
        bleed.auto_detect = false;
        Ok(ProductionOptions {
            finish_size: self.finish_size,
            scaling: self.scaling,
            alignment: self.alignment,
            bleed,
            page_gap: self.page_gap,
            press_sheet: self.press_sheet,
            press_sheet_orientation: self.press_sheet_orientation,
            press_margins: self.press_margins,
            press_margins_need_review: matches!(self.press_margins, PressMargins::Manual(_)),
            output: self.output,
            reverse_backs: false,
            duplex_flip: self.duplex_flip,
            duplex_calibration: crate::DuplexCalibration::ZERO,
            binding: self.binding,
            direction: BindingDirection::LeftToRight,
            arrangement: self.arrangement,
            flat_arrangement: FlatArrangement::TwoUpSequential,
            signatures,
            spine_gutter: Length::ZERO,
            front_flyleaves: 0,
            back_flyleaves: 0,
            blank_pages_before: Vec::new(),
            source_rotation: self.source_rotation,
            creep: self.creep,
            marks: self.marks,
        })
    }
}
