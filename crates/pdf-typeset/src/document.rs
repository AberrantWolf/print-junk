//! Format-neutral output of source preparation.

use crate::{OutlineEntry, PageBreakRule, TypesetConfig};

/// Settings that affect source conversion rather than page layout.
///
/// Changing these requires preparing the source again; page size, margins, and
/// typography only require recompiling an already-prepared document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionOptions {
    pub smart_punctuation: bool,
    pub page_breaks: Vec<PageBreakRule>,
}

impl ConversionOptions {
    pub fn from_config(config: &TypesetConfig) -> Self {
        Self {
            smart_punctuation: config.smart_punctuation,
            page_breaks: config.page_breaks.clone(),
        }
    }
}

/// Counts of how source content was handled, for preflight and diagnostics.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ImportStats {
    pub math_native: usize,
    pub math_image: usize,
    pub math_raw: usize,
    pub images_ok: usize,
    pub images_failed: usize,
    pub footnotes: usize,
    pub citations: usize,
}

/// Source converted to Typst body markup and all files needed to compile it.
pub struct PreparedDocument {
    pub body: String,
    pub assets: Vec<(String, Vec<u8>)>,
    pub outline: Vec<OutlineEntry>,
    pub title: Option<String>,
    pub stats: ImportStats,
}
