//! Versioned project data, independent of windows, textures, font enumeration,
//! command queues and in-flight preview caches. Payloads share immutable storage.
use pdf_flashcards::{ColumnRole, Duplex, MeasurementSystem};
use pdf_typeset::{InputFormat, TypesetConfig};
use pdf_units::PaperSize;
use pj_document::{Diagnostic, FallbackFinding, Publication, PublicationEditPlan, StyleMode};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc};

pub type SharedAssets = Arc<Vec<(String, Vec<u8>)>>;
pub type SectionOverrides = std::collections::HashMap<String, pdf_typeset::SectionOverride>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SizingMode {
    Grid,
    CardSize,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FlashcardSettings {
    pub csv_path: String,
    pub csv_has_headers: bool,
    pub column_roles: Vec<ColumnRole>,
    #[serde(skip)]
    pub paste_text: String,
    pub paper_size: PaperSize,
    pub measurement_system: MeasurementSystem,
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
    pub duplex: Duplex,
}
impl Default for FlashcardSettings {
    fn default() -> Self {
        Self {
            csv_path: String::new(),
            csv_has_headers: true,
            column_roles: Vec::new(),
            paste_text: String::new(),
            paper_size: PaperSize::Letter,
            measurement_system: MeasurementSystem::Inches,
            sizing_mode: SizingMode::Grid,
            margin_top: 10.16,
            margin_bottom: 10.16,
            margin_left: 10.16,
            margin_right: 10.16,
            card_width: 63.5,
            card_height: 88.9,
            rows: 2,
            columns: 3,
            row_spacing: 5.08,
            column_spacing: 5.08,
            front_font_size_pt: 12.0,
            back_font_size_pt: 12.0,
            duplex: Duplex::LongEdge,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TypesettingWorkspace {
    #[default]
    Source,
    Structure,
    Style,
    Output,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ImportedSource {
    pub source: String,
    #[serde(alias = "html", skip_serializing)]
    pub payload: Arc<String>,
    #[serde(default = "default_import_kind")]
    pub kind: InputFormat,
    #[serde(deserialize_with = "deserialize_legacy_assets", skip_serializing)]
    pub raw_assets: SharedAssets,
    pub overrides: SectionOverrides,
    pub asset_report: Option<pdf_import::AssetReport>,
}
fn default_import_kind() -> InputFormat {
    InputFormat::Html
}

/// Legacy v3 inline assets; explicit archives now store verified blob references.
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

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PublicationSource {
    pub source: String,
    pub style_mode: StyleMode,
    pub experimental_fixed_layout: bool,
    pub overrides: SectionOverrides,
    pub diagnostics: Vec<Diagnostic>,
    pub fallback_findings: Vec<FallbackFinding>,
    pub accepted_fallbacks: Vec<String>,
    #[serde(skip_serializing)]
    pub source_bytes: Arc<Vec<u8>>,
    #[serde(skip)]
    pub publication: Option<Arc<Publication>>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TypesettingSettings {
    pub source_path: Option<PathBuf>,
    #[serde(skip)]
    pub source_text: String,
    pub format: InputFormat,
    pub config: TypesetConfig,
    pub include_imported_sources: bool,
    pub edit_plan: PublicationEditPlan,
    pub workspace: TypesettingWorkspace,
    pub preview_visible: bool,
    pub structure_inspector_open: bool,
    pub import: Option<ImportedSource>,
    pub publication: Option<PublicationSource>,
}
impl Default for TypesettingSettings {
    fn default() -> Self {
        Self {
            source_path: None,
            source_text: String::new(),
            format: InputFormat::Markdown,
            config: TypesetConfig::default(),
            include_imported_sources: true,
            edit_plan: PublicationEditPlan::default(),
            workspace: TypesettingWorkspace::Source,
            preview_visible: true,
            structure_inspector_open: false,
            import: None,
            publication: None,
        }
    }
}
