//! Frozen version-2 schema. Never deserialize old jobs using new defaults.
use super::{
    BindingType, BleedOptions, CreepOptions, FinishSizeBasis, FlipAxis, ImposeError,
    ImpositionJobOptions, OutputPlan, PRODUCTION_CONFIG_VERSION, PageAlignment, PageArrangement,
    PageGap, PressMargins, PressSheetOrientationMode, ProductionMarks, ProductionOptions, Result,
    Rotation, ScalingPolicy, SignatureOptions, Size, legacy_press_sheet_orientation_mode,
};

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
        Ok(ImpositionJobOptions {
            version: PRODUCTION_CONFIG_VERSION,
            input_files: self.input_files,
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
        Ok(ProductionOptions {
            finish_size: self.finish_size,
            scaling: self.scaling,
            alignment: self.alignment,
            bleed: self.bleed,
            page_gap: self.page_gap,
            press_sheet: self.press_sheet,
            press_sheet_orientation: self.press_sheet_orientation,
            press_margins: self.press_margins,
            press_margins_need_review: matches!(self.press_margins, PressMargins::Manual(_)),
            output: self.output,
            duplex_flip: self.duplex_flip,
            duplex_calibration: crate::DuplexCalibration::ZERO,
            binding: self.binding,
            arrangement: self.arrangement,
            signatures,
            source_rotation: self.source_rotation,
            creep: self.creep,
            marks: self.marks,
        })
    }
}
