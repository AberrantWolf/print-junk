//! Source-neutral publication model shared by importers and renderers.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod approvals;
mod resolution;
pub use approvals::{FallbackFinding, OutputAuthorization, PresentationFallback};
mod structure;

pub use resolution::{ResolvedSection, resolve_publication_edits};

pub use structure::{
    AnchorPlacement, Confidence, ContentsOptions, GeneratedContent, InsertionPoint, PageLabel,
    PublicationEdit, PublicationEditPlan, ResolutionFinding, ResolvedPublicationEdits,
    SectionIndex, SectionSourceRange, StructureEvidence, StructureId, StructureKind, StructureNode,
    StructureRange, StructureSuggestion, SuggestionKind, TitlePageOptions, analyze_structure,
};

/// Source document format used by generic text acquisition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum InputFormat {
    #[default]
    Markdown,
    Plaintext,
    Html,
    Epub,
}

impl InputFormat {
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "md" | "markdown" | "mdown" | "mkd" => Some(Self::Markdown),
            "txt" | "text" => Some(Self::Plaintext),
            "html" | "htm" | "xhtml" => Some(Self::Html),
            "epub" => Some(Self::Epub),
            _ => None,
        }
    }
}

/// Where a section begins in the physical page sequence.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PageStart {
    /// Continue in the current flow.
    #[default]
    Continue,
    /// Begin on the next page, regardless of side.
    Next,
    /// Begin on the front of a leaf.
    Recto,
    /// Begin on the back of a leaf.
    Verso,
}

impl Serialize for PageStart {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match self {
            Self::Continue => "continue",
            Self::Next => "next",
            Self::Recto => "recto",
            Self::Verso => "verso",
        })
    }
}

impl<'de> Deserialize<'de> for PageStart {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = PageStart;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a page-start name or legacy boolean")
            }

            fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
                Ok(if value {
                    PageStart::Next
                } else {
                    PageStart::Continue
                })
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                match value {
                    "continue" => Ok(PageStart::Continue),
                    "next" | "next-page" => Ok(PageStart::Next),
                    "recto" => Ok(PageStart::Recto),
                    "verso" => Ok(PageStart::Verso),
                    _ => Err(E::unknown_variant(
                        value,
                        &["continue", "next", "recto", "verso"],
                    )),
                }
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

impl PageStart {
    /// Typst destination used for a sided page break.
    pub const fn typst_side(self) -> Option<&'static str> {
        match self {
            Self::Recto => Some("odd"),
            Self::Verso => Some("even"),
            Self::Continue | Self::Next => None,
        }
    }

    /// Paged-media `break-before` value for the same logical intent.
    pub const fn css_break_before(self) -> Option<&'static str> {
        match self {
            Self::Continue => None,
            Self::Next => Some("page"),
            Self::Recto => Some("right"),
            Self::Verso => Some("left"),
        }
    }
}

/// Physical side requested for an already-paginated item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageSide {
    Recto,
    Verso,
}

/// Reading direction used to translate EPUB left/right spread placement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgressionDirection {
    #[default]
    Ltr,
    Rtl,
    Default,
}

impl ProgressionDirection {
    pub const fn side_for_left(self) -> PageSide {
        match self {
            Self::Rtl => PageSide::Recto,
            Self::Ltr | Self::Default => PageSide::Verso,
        }
    }

    pub const fn side_for_right(self) -> PageSide {
        match self {
            Self::Rtl => PageSide::Verso,
            Self::Ltr | Self::Default => PageSide::Recto,
        }
    }
}

/// Rendering intent attached to a spine item.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutIntent {
    #[default]
    Reflowable,
    Fixed,
}

/// Confidence tier for rendering a fixed-layout content item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FixedLayoutClass {
    StableFacsimile,
    ExperimentalComplex,
    Unsupported,
}

/// Coordinate-space dimensions declared by fixed-layout XHTML/SVG.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
}

impl Viewport {
    pub fn aspect_ratio(self) -> f32 {
        self.width / self.height
    }
}

/// User-facing rendering strategy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StyleMode {
    #[default]
    Retypeset,
    Publisher,
}

/// Severity of an import or rendering diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// Structured preflight information that can be shown by CLI and GUI alike.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: String,
    pub message: String,
    pub resource: Option<String>,
    pub location: Option<String>,
}

impl Diagnostic {
    pub fn warning(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            code: code.into(),
            message: message.into(),
            resource: None,
            location: None,
        }
    }

    pub fn for_resource(mut self, resource: impl Into<String>) -> Self {
        self.resource = Some(resource.into());
        self
    }
}

/// Publication-level descriptive metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metadata {
    pub identifier: Option<String>,
    pub title: Option<String>,
    pub language: Option<String>,
    pub creators: Vec<String>,
    pub publisher: Option<String>,
    pub description: Option<String>,
}

/// Provenance retained so references can be reloaded without serializing bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SourceRef {
    Local { path: String },
    Remote { url: String },
    Embedded { name: String },
    Memory { label: String },
}

/// A stable table-of-contents entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavigationEntry {
    pub id: String,
    pub title: String,
    pub href: String,
    pub children: Vec<Self>,
}

/// Minimal semantic inline model used by source-normalizing importers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum Inline {
    Text(String),
    Emphasis(Vec<Self>),
    Strong(Vec<Self>),
    Code(String),
    Link { href: String, content: Vec<Self> },
    Image { src: String, alt: String },
    Math(String),
}

/// Minimal semantic block model. Backends may retain richer source data beside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Block {
    Heading {
        id: String,
        level: u8,
        content: Vec<Inline>,
        page_start: Option<PageStart>,
    },
    Paragraph {
        content: Vec<Inline>,
    },
    Code {
        language: Option<String>,
        text: String,
    },
    Quote {
        blocks: Vec<Self>,
    },
    List {
        ordered: bool,
        items: Vec<Vec<Self>>,
    },
    Table {
        header: Vec<Vec<Inline>>,
        rows: Vec<Vec<Vec<Inline>>>,
    },
    ThematicBreak,
}

/// One resource in the publication reading order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentItem {
    pub id: String,
    /// Structural title for this reading-order item. It may come from source
    /// navigation or an accepted proposal without rewriting source bytes.
    #[serde(default)]
    pub title: Option<String>,
    pub href: String,
    pub media_type: String,
    pub layout: LayoutIntent,
    /// Imported structural intent for this reading-order boundary. `None`
    /// means the source supplied no reliable instruction.
    #[serde(default)]
    pub page_start: Option<PageStart>,
    pub fixed_class: Option<FixedLayoutClass>,
    pub viewport: Option<Viewport>,
    pub page_side: Option<PageSide>,
    /// Typed generated matter has no source asset. Keeping this explicit
    /// prevents publisher-layout adapters from treating a synthetic URI as an
    /// EPUB/HTML resource that ought to exist in the asset store.
    #[serde(default)]
    pub generated: Option<GeneratedContent>,
    pub blocks: Vec<Block>,
}

impl ContentItem {
    pub fn structure_id(&self) -> StructureId {
        if self.generated.is_some() {
            StructureId::new(&self.id)
        } else {
            StructureId::reading_item(&self.id)
        }
    }
}

/// Source-neutral publication assembled by an importer.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Publication {
    pub metadata: Metadata,
    pub source: Option<SourceRef>,
    pub progression: ProgressionDirection,
    pub reading_order: Vec<ContentItem>,
    pub navigation: Vec<NavigationEntry>,
    pub assets: AssetStore,
    pub diagnostics: Vec<Diagnostic>,
}

impl Publication {
    /// Identity of source content and its supplied resources, independent of
    /// paths' modification times and of cheap in-memory snapshot clones.
    pub fn content_fingerprint(&self) -> String {
        let mut digest = Sha256::new();
        digest.update(b"print-junk-publication-v1\0");
        digest.update(
            serde_json::to_vec(&(
                &self.metadata,
                self.progression,
                &self.reading_order,
                &self.navigation,
                &self.assets.names,
            ))
            .expect("publication metadata is serializable"),
        );
        for hash in self.assets.by_hash.keys() {
            digest.update(hash.as_bytes());
        }
        format!("{:x}", digest.finalize())
    }
    pub fn is_mixed_layout(&self) -> bool {
        let has_fixed = self
            .reading_order
            .iter()
            .any(|item| item.layout == LayoutIntent::Fixed);
        let has_reflowable = self
            .reading_order
            .iter()
            .any(|item| item.layout == LayoutIntent::Reflowable);
        has_fixed && has_reflowable
    }

    /// A backend-neutral tree used by the structure editor and CLI inspection.
    pub fn structure(&self) -> Vec<StructureNode> {
        structure::publication_structure(self)
    }

    /// Reading-order item that owns an item or nested section ID.
    pub fn reading_order_index_for_structure(&self, id: &StructureId) -> Option<usize> {
        structure::reading_order_index_for_structure(self, id)
    }

    /// Plain-text source proof for an item or nested section. This is cheap and
    /// available before pagination, making it suitable for structure review.
    pub fn structure_excerpt(&self, id: &StructureId, max_chars: usize) -> Option<String> {
        structure::structure_excerpt(self, id, max_chars)
    }
}

/// A content-addressed resource plus its original package name and media type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub hash: String,
    pub name: String,
    pub media_type: Option<String>,
    pub bytes: Vec<u8>,
}

/// Deduplicated asset storage. Names map to hashes; identical bytes are stored once.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AssetStore {
    by_hash: BTreeMap<String, Arc<Asset>>,
    names: BTreeMap<String, String>,
}

impl AssetStore {
    pub fn insert(
        &mut self,
        name: impl Into<String>,
        media_type: Option<String>,
        bytes: Vec<u8>,
    ) -> String {
        let name = name.into();
        let hash = format!("{:x}", Sha256::digest(&bytes));
        self.by_hash.entry(hash.clone()).or_insert_with(|| {
            Arc::new(Asset {
                hash: hash.clone(),
                name: name.clone(),
                media_type,
                bytes,
            })
        });
        self.names.insert(name, hash.clone());
        hash
    }

    pub fn get(&self, name: &str) -> Option<&Asset> {
        self.names
            .get(name)
            .and_then(|hash| self.by_hash.get(hash))
            .map(AsRef::as_ref)
    }

    pub fn get_by_hash(&self, hash: &str) -> Option<&Asset> {
        self.by_hash.get(hash).map(AsRef::as_ref)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Asset> {
        self.by_hash.values().map(AsRef::as_ref)
    }

    pub fn len(&self) -> usize {
        self.by_hash.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_hash.is_empty()
    }
}

/// Resolves a source-relative resource without tying importers to I/O.
pub trait AssetResolver {
    fn fetch(&self, src: &str) -> Option<Vec<u8>>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NoAssets;

impl AssetResolver for NoAssets {
    fn fetch(&self, _src: &str) -> Option<Vec<u8>> {
        None
    }
}

/// Resolver decorator that records fetched resources for portable replay.
pub struct CapturingResolver<'a> {
    inner: &'a dyn AssetResolver,
    captured: RefCell<HashMap<String, Vec<u8>>>,
}

impl<'a> CapturingResolver<'a> {
    pub fn new(inner: &'a dyn AssetResolver) -> Self {
        Self {
            inner,
            captured: RefCell::new(HashMap::new()),
        }
    }

    pub fn into_assets(self) -> Vec<(String, Vec<u8>)> {
        self.captured.into_inner().into_iter().collect()
    }
}

impl AssetResolver for CapturingResolver<'_> {
    fn fetch(&self, src: &str) -> Option<Vec<u8>> {
        let bytes = self.inner.fetch(src)?;
        self.captured
            .borrow_mut()
            .insert(src.to_string(), bytes.clone());
        Some(bytes)
    }
}

/// In-memory resolver used by portable project files and import caches.
pub struct MapResolver {
    assets: HashMap<String, Vec<u8>>,
}

impl MapResolver {
    pub fn new(assets: impl IntoIterator<Item = (String, Vec<u8>)>) -> Self {
        Self {
            assets: assets.into_iter().collect(),
        }
    }
}

impl AssetResolver for MapResolver {
    fn fetch(&self, src: &str) -> Option<Vec<u8>> {
        self.assets.get(src).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assets_are_deduplicated_by_content() {
        let mut store = AssetStore::default();
        let a = store.insert("a.png", Some("image/png".into()), vec![1, 2, 3]);
        let b = store.insert("b.png", Some("image/png".into()), vec![1, 2, 3]);
        assert_eq!(a, b);
        assert_eq!(store.len(), 1);
        assert_eq!(store.get("b.png").unwrap().bytes, [1, 2, 3]);
    }

    #[test]
    fn progression_maps_physical_sides() {
        assert_eq!(ProgressionDirection::Ltr.side_for_left(), PageSide::Verso);
        assert_eq!(ProgressionDirection::Rtl.side_for_left(), PageSide::Recto);
    }
}
