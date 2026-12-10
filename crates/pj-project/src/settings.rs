//! Versioned project data, independent of windows, textures, font enumeration,
//! command queues and in-flight preview caches. Payloads share immutable storage.

#[cfg(any(feature = "typesetting", feature = "flashcards"))]
use serde::{Deserialize, Serialize};
#[cfg(feature = "typesetting")]
use std::{path::PathBuf, sync::Arc};

#[cfg(feature = "typesetting")]
pub type SharedAssets = Arc<Vec<(String, Vec<u8>)>>;
#[cfg(feature = "typesetting")]
pub type SectionOverrides = std::collections::HashMap<String, pj_typesetting::SectionOverride>;

#[cfg(feature = "flashcards")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SizingMode {
    Grid,
    CardSize,
}

#[cfg(feature = "flashcards")]
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FlashcardSettings {
    pub csv_path: String,
    pub csv_has_headers: bool,
    pub column_roles: Vec<pj_flashcards::ColumnRole>,
    #[serde(skip)]
    pub paste_text: String,
    pub paper_size: pj_units::PaperSize,
    pub measurement_system: pj_flashcards::MeasurementSystem,
    pub sizing_mode: SizingMode,
    pub margin_top: f32,
    pub margin_bottom: f32,
    pub margin_left: f32,
    pub margin_right: f32,
    pub card_width: f32,
    pub card_height: f32,
    pub rows: usize,
    pub columns: usize,
    pub row_spacing: f32,
    pub column_spacing: f32,
    #[serde(alias = "font_size_pt")]
    pub front_font_size_pt: f32,
    pub back_font_size_pt: f32,
    pub duplex: pj_flashcards::Duplex,
    pub duplex_calibration: pj_units::DuplexCalibration,
}

#[cfg(feature = "flashcards")]
impl Default for FlashcardSettings {
    fn default() -> Self {
        Self {
            csv_path: String::new(),
            csv_has_headers: true,
            column_roles: Vec::new(),
            paste_text: String::new(),
            paper_size: pj_units::PaperSize::Letter,
            measurement_system: pj_flashcards::MeasurementSystem::Inches,
            sizing_mode: SizingMode::CardSize,
            margin_top: 10.16,
            margin_bottom: 10.16,
            margin_left: 10.16,
            margin_right: 10.16,
            card_width: 63.5,
            card_height: 88.9,
            rows: 2,
            columns: 2,
            row_spacing: 5.08,
            column_spacing: 5.08,
            front_font_size_pt: 12.0,
            back_font_size_pt: 12.0,
            duplex: pj_flashcards::Duplex::LongEdge,
            duplex_calibration: pj_units::DuplexCalibration::ZERO,
        }
    }
}

#[cfg(feature = "typesetting")]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TypesettingWorkspace {
    #[default]
    Source,
    /// Reads the retired v6 structure workspace and is normalized to Source.
    #[serde(rename = "structure")]
    LegacyStructure,
    Style,
    Output,
}

#[cfg(feature = "typesetting")]
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ImportedSource {
    pub source: String,
    #[serde(alias = "html", skip_serializing)]
    pub payload: Arc<String>,
    #[serde(default = "default_import_kind")]
    pub kind: pj_typesetting::InputFormat,
    #[serde(deserialize_with = "deserialize_legacy_assets", skip_serializing)]
    pub raw_assets: SharedAssets,
    pub overrides: SectionOverrides,
    pub asset_report: Option<pj_import::AssetReport>,
}

#[cfg(feature = "typesetting")]
fn default_import_kind() -> pj_typesetting::InputFormat {
    pj_typesetting::InputFormat::Html
}

/// Legacy v3 inline assets; explicit archives now store verified blob references.
#[cfg(feature = "typesetting")]
pub fn deserialize_legacy_assets<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<SharedAssets, D::Error> {
    use base64::Engine as _;
    Vec::<(String, String)>::deserialize(deserializer)?
        .into_iter()
        .map(|(name, bytes)| {
            base64::engine::general_purpose::STANDARD
                .decode(bytes)
                .map(|bytes| (name, bytes))
                .map_err(serde::de::Error::custom)
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Arc::new)
}

#[cfg(feature = "typesetting")]
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TypesettingSettings {
    pub source_path: Option<PathBuf>,
    #[serde(skip)]
    pub source_text: String,
    pub format: pj_typesetting::InputFormat,
    pub config: pj_typesetting::TypesetConfig,
    pub include_imported_sources: bool,
    pub workspace: TypesettingWorkspace,
    pub preview_visible: bool,
    pub watch_source_file: bool,
    pub import: Option<ImportedSource>,
    pub retired_ebook_source: Option<String>,
}

#[cfg(feature = "typesetting")]
impl Default for TypesettingSettings {
    fn default() -> Self {
        Self {
            source_path: None,
            source_text: String::new(),
            format: pj_typesetting::InputFormat::Markdown,
            config: pj_typesetting::TypesetConfig::default(),
            include_imported_sources: true,
            workspace: TypesettingWorkspace::Source,
            preview_visible: true,
            watch_source_file: true,
            import: None,
            retired_ebook_source: None,
        }
    }
}
