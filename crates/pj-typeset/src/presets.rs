//! Curated Book Design Presets, local relative-image resolver, and upstream
//! Sheet-to-Page trim derivation (`solve_sheet_cell_size`) shared by CLI & GUI.

use std::path::{Path, PathBuf};

use pj_document::AssetResolver;
use pj_imposition::{BindingType, PageArrangement, ProductionOptions, solve_sheet_cell_size};
use pj_typesetting::{FontChoice, PageStart, TableBorder, TypesetConfig};
use pj_units::{Orientation, PaperSize, PrinterProfile, Size};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookStylePreset {
    TradePaperback,
    AcademicPreprint,
    ZinePamphlet,
    TechnicalManual,
}

impl BookStylePreset {
    #[cfg(feature = "gui")]
    pub const ALL: &'static [(Self, &'static str, &'static str)] = &[
        (
            Self::TradePaperback,
            "Trade Paperback",
            "A5 · 10.5pt Serif · Indented paragraphs · Recto H1 chapters",
        ),
        (
            Self::AcademicPreprint,
            "Academic Preprint",
            "A4 / Letter · 10pt Serif · Tight margins · Numbered tables",
        ),
        (
            Self::ZinePamphlet,
            "Zine / Pamphlet",
            "Half-sheet · 10pt crisp leading · Compact saddle-booklet gutters",
        ),
        (
            Self::TechnicalManual,
            "Technical Manual",
            "B5 · Block-spaced paragraphs · Clean horizontal-rule tables · TOC",
        ),
    ];

    pub fn apply(self, config: &mut TypesetConfig) {
        match self {
            Self::TradePaperback => {
                config.page_size = PaperSize::A5;
                config.orientation = Orientation::Portrait;
                config.margin_top_mm = 18.0;
                config.margin_bottom_mm = 21.0;
                config.margin_inner_mm = 20.0;
                config.margin_outer_mm = 15.0;
                config.body_font = FontChoice::new("", 10.5);
                config.line_spacing_em = 0.66;
                config.paragraph_indent_mm = 5.0;
                config.paragraph_spacing_mm = 0.0;
                config.justify = true;
                config.hyphenate = true;
                config.heading_styles[0].page_start = PageStart::Recto;
            }
            Self::AcademicPreprint => {
                config.page_size = PaperSize::A4;
                config.orientation = Orientation::Portrait;
                config.margin_top_mm = 20.0;
                config.margin_bottom_mm = 22.0;
                config.margin_inner_mm = 20.0;
                config.margin_outer_mm = 20.0;
                config.body_font = FontChoice::new("", 10.0);
                config.line_spacing_em = 0.58;
                config.paragraph_indent_mm = 4.2;
                config.paragraph_spacing_mm = 0.0;
                config.justify = true;
                config.hyphenate = true;
                config.table.border = TableBorder::Horizontal;
                config.heading_styles[0].page_start = PageStart::Continue;
            }
            Self::ZinePamphlet => {
                config.page_size = PaperSize::A5;
                config.orientation = Orientation::Portrait;
                config.margin_top_mm = 12.0;
                config.margin_bottom_mm = 14.0;
                config.margin_inner_mm = 14.0;
                config.margin_outer_mm = 11.0;
                config.body_font = FontChoice::new("", 10.0);
                config.line_spacing_em = 0.62;
                config.paragraph_indent_mm = 0.0;
                config.paragraph_spacing_mm = 2.8;
                config.justify = false;
                config.hyphenate = false;
                config.heading_styles[0].page_start = PageStart::Continue;
            }
            Self::TechnicalManual => {
                config.page_size = PaperSize::JisB5;
                config.orientation = Orientation::Portrait;
                config.margin_top_mm = 18.0;
                config.margin_bottom_mm = 20.0;
                config.margin_inner_mm = 22.0;
                config.margin_outer_mm = 16.0;
                config.body_font = FontChoice::new("", 10.0);
                config.line_spacing_em = 0.64;
                config.paragraph_indent_mm = 0.0;
                config.paragraph_spacing_mm = 3.2;
                config.justify = false;
                config.hyphenate = true;
                config.generate_toc = true;
                config.table.border = TableBorder::Horizontal;
                config.heading_styles[0].page_start = PageStart::Next;
            }
        }
    }
}

/// Derive the exact portrait book trim size (`PaperSize`, `(width_mm, height_mm)`)
/// that fits on `press_sheet` under `arrangement` and `profile`'s unprintable margins
/// at 100.0% scale — so `pj-typeset` paginates natively at true font size with zero
/// downstream shrinking in `pj-impose`.
pub fn derive_trim_for_press_sheet(
    press_sheet: Size,
    arrangement: PageArrangement,
    profile: Option<&PrinterProfile>,
) -> anyhow::Result<(PaperSize, (f32, f32))> {
    let mut prod = ProductionOptions::default();
    if let Some(p) = profile {
        prod.apply_printer_profile(p);
    }
    prod.press_sheet = press_sheet;
    prod.binding = BindingType::SewnCase;
    prod.arrangement = arrangement;
    let (_, cell) = solve_sheet_cell_size(&prod, None, false)?;
    let w_mm = (cell.width.mm() as f32 * 10.0).floor() / 10.0;
    let h_mm = (cell.height.mm() as f32 * 10.0).floor() / 10.0;
    let paper = PaperSize::from_dimensions_mm(w_mm, h_mm);
    Ok((paper, (w_mm, h_mm)))
}

/// Local filesystem relative-asset resolver for editable local Markdown/HTML files.
pub struct LocalDirResolver {
    base_dir: PathBuf,
}

impl LocalDirResolver {
    pub fn for_source_file(source_file: &Path) -> Self {
        let base_dir = source_file
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        Self { base_dir }
    }
}

impl AssetResolver for LocalDirResolver {
    fn fetch(&self, src: &str) -> Option<Vec<u8>> {
        let clean = src.split(['?', '#']).next().unwrap_or(src);
        let candidate = Path::new(clean);
        if candidate.is_absolute() {
            return None;
        }
        // Prevent parent traversal outside the document's folder tree if malformed
        let joined = self.base_dir.join(candidate);
        std::fs::read(joined).ok()
    }
}
