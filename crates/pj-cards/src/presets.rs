//! Shared card-size & grid presets and conversion between `FlashcardSettings`
//! (project DTO) and `FlashcardOptions` (library engine).

use pj_flashcards::FlashcardOptions;
use pj_project::{FlashcardSettings, SizingMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardPreset {
    Poker,
    Index3x5,
    IsoA7,
    IsoA8,
    Fill2x4,
    Fill2x3,
}

impl CardPreset {
    #[cfg(feature = "gui")]
    pub const ALL: &'static [(Self, &'static str)] = &[
        (Self::Poker, "Poker (2.5×3.5\")"),
        (Self::Index3x5, "Index (3×5\")"),
        (Self::IsoA7, "ISO A7 (74×105 mm)"),
        (Self::IsoA8, "ISO A8 (52×74 mm)"),
        (Self::Fill2x4, "Fill 2×4 Grid (8/sh)"),
        (Self::Fill2x3, "Fill 2×3 Grid (6/sh)"),
    ];

    pub fn apply_to_options(self, opts: &mut FlashcardOptions) -> SizingMode {
        match self {
            Self::Poker => {
                opts.card_width_mm = 63.5;
                opts.card_height_mm = 88.9;
                let (r, c) = opts.fit_grid_for_card_size();
                opts.rows = r;
                opts.columns = c;
                SizingMode::CardSize
            }
            Self::Index3x5 => {
                opts.card_width_mm = 127.0;
                opts.card_height_mm = 76.2;
                let (r, c) = opts.fit_grid_for_card_size();
                opts.rows = r;
                opts.columns = c;
                SizingMode::CardSize
            }
            Self::IsoA7 => {
                opts.card_width_mm = 74.0;
                opts.card_height_mm = 105.0;
                let (r, c) = opts.fit_grid_for_card_size();
                opts.rows = r;
                opts.columns = c;
                SizingMode::CardSize
            }
            Self::IsoA8 => {
                opts.card_width_mm = 52.0;
                opts.card_height_mm = 74.0;
                let (r, c) = opts.fit_grid_for_card_size();
                opts.rows = r;
                opts.columns = c;
                SizingMode::CardSize
            }
            Self::Fill2x4 => {
                opts.columns = 2;
                opts.rows = 4;
                let (cw, ch) = opts.card_size_for_grid();
                opts.card_width_mm = cw;
                opts.card_height_mm = ch;
                SizingMode::Grid
            }
            Self::Fill2x3 => {
                opts.columns = 2;
                opts.rows = 3;
                let (cw, ch) = opts.card_size_for_grid();
                opts.card_width_mm = cw;
                opts.card_height_mm = ch;
                SizingMode::Grid
            }
        }
    }
}

pub fn options_from_settings(s: &FlashcardSettings) -> FlashcardOptions {
    let (pw, ph) = s.paper_size.dimensions_mm();
    let mut opts = FlashcardOptions {
        page_width_mm: pw,
        page_height_mm: ph,
        margin_top_mm: s.margin_top,
        margin_bottom_mm: s.margin_bottom,
        margin_left_mm: s.margin_left,
        margin_right_mm: s.margin_right,
        card_width_mm: s.card_width,
        card_height_mm: s.card_height,
        rows: s.rows.max(1),
        columns: s.columns.max(1),
        row_spacing_mm: s.row_spacing,
        column_spacing_mm: s.column_spacing,
        front_font_size_pt: s.front_font_size_pt,
        back_font_size_pt: s.back_font_size_pt,
        duplex: s.duplex,
        duplex_calibration: s.duplex_calibration,
    };
    match s.sizing_mode {
        SizingMode::CardSize => {
            let (r, c) = opts.fit_grid_for_card_size();
            opts.rows = r;
            opts.columns = c;
        }
        SizingMode::Grid => {
            let (cw, ch) = opts.card_size_for_grid();
            opts.card_width_mm = cw;
            opts.card_height_mm = ch;
        }
    }
    opts
}

#[cfg(feature = "gui")]
pub fn sync_settings_from_options(s: &mut FlashcardSettings, opts: &FlashcardOptions) {
    s.paper_size = pj_units::PaperSize::from_dimensions_mm(opts.page_width_mm, opts.page_height_mm);
    s.margin_top = opts.margin_top_mm;
    s.margin_bottom = opts.margin_bottom_mm;
    s.margin_left = opts.margin_left_mm;
    s.margin_right = opts.margin_right_mm;
    s.card_width = opts.card_width_mm;
    s.card_height = opts.card_height_mm;
    s.rows = opts.rows;
    s.columns = opts.columns;
    s.row_spacing = opts.row_spacing_mm;
    s.column_spacing = opts.column_spacing_mm;
    s.front_font_size_pt = opts.front_font_size_pt;
    s.back_font_size_pt = opts.back_font_size_pt;
    s.duplex = opts.duplex;
    s.duplex_calibration = opts.duplex_calibration;
}
