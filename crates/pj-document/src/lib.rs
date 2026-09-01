//! Shared source-format and asset-resolution primitives for authoring inputs.

use std::cell::RefCell;
use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// One consistent explanation for the ebook-to-print boundary.
///
/// GUI, CLI, import, and project migration paths use the same copy so an EPUB
/// cannot appear supported in one surface and rejected without guidance in
/// another.
pub const EPUB_TO_PDF_GUIDANCE: &str = "Print Junk does not edit or paginate EPUB files. Export the ebook to PDF with Calibre, then open that PDF in Imposition.";

/// Source document format accepted by Print Junk's authoring pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum InputFormat {
    #[default]
    Markdown,
    Plaintext,
    Html,
}

impl InputFormat {
    pub const EDITABLE_EXTENSIONS: &'static [&'static str] = &["txt", "text"];
    pub const IMPORT_EXTENSIONS: &'static [&'static str] =
        &["md", "markdown", "mdown", "mkd", "html", "htm", "xhtml"];
    pub const SUPPORTED_EXTENSIONS: &'static [&'static str] = &[
        "md", "markdown", "mdown", "mkd", "txt", "text", "html", "htm", "xhtml",
    ];

    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "md" | "markdown" | "mdown" | "mkd" => Some(Self::Markdown),
            "txt" | "text" => Some(Self::Plaintext),
            "html" | "htm" | "xhtml" => Some(Self::Html),
            _ => None,
        }
    }
}

/// One authoritative routing decision for file pickers, drag/drop, imports,
/// CLI input, and migration recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceFileKind {
    Authoring(InputFormat),
    Ebook,
}

pub fn classify_source_extension(ext: &str) -> Option<SourceFileKind> {
    InputFormat::from_extension(ext)
        .map(SourceFileKind::Authoring)
        .or_else(|| {
            ext.eq_ignore_ascii_case("epub")
                .then_some(SourceFileKind::Ebook)
        })
}

/// Where a section begins in the physical page sequence.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PageStart {
    #[default]
    Continue,
    Next,
    Recto,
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
    fn supported_extensions_are_classified_consistently() {
        for extension in InputFormat::SUPPORTED_EXTENSIONS {
            assert!(
                InputFormat::from_extension(extension).is_some(),
                "{extension}"
            );
        }
        assert_eq!(InputFormat::from_extension("EPUB"), None);
        assert_eq!(
            classify_source_extension("EPUB"),
            Some(SourceFileKind::Ebook)
        );
        assert_eq!(classify_source_extension("pdf"), None);
    }

    #[test]
    fn legacy_page_break_boolean_still_migrates() {
        assert_eq!(
            serde_json::from_str::<PageStart>("true").unwrap(),
            PageStart::Next
        );
        assert_eq!(
            serde_json::from_str::<PageStart>("false").unwrap(),
            PageStart::Continue
        );
    }

    #[test]
    fn capturing_resolver_records_portable_assets() {
        let source = MapResolver::new([("image.png".to_owned(), vec![1, 2, 3])]);
        let capture = CapturingResolver::new(&source);
        assert_eq!(capture.fetch("image.png"), Some(vec![1, 2, 3]));
        assert_eq!(
            capture.into_assets(),
            vec![("image.png".to_owned(), vec![1, 2, 3])]
        );
    }
}
