use crate::types::{FlashcardError, Result};
use pj_units::{DuplexCalibration, FlipAxis};

/// How the printed sheet is flipped for two-sided printing, mirroring the
/// terminology of OS print dialogs so the user can simply match their printer.
///
/// The back of each card is positioned as the mirror of its front about the page
/// centre, so card backs line up behind their fronts after the sheet is flipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Duplex {
    /// Two-sided, flip on the long edge: backs mirror left↔right (the default).
    #[default]
    LongEdge,
    /// Two-sided, flip on the short edge: backs mirror top↔bottom.
    ShortEdge,
    /// Single-sided: only the fronts are printed.
    OneSided,
}

impl Duplex {
    /// Physical flip axis for two-sided modes, or `None` for one-sided printing.
    pub const fn flip_axis(self) -> Option<FlipAxis> {
        match self {
            Self::LongEdge => Some(FlipAxis::LongEdge),
            Self::ShortEdge => Some(FlipAxis::ShortEdge),
            Self::OneSided => None,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FlashcardOptions {
    pub page_width_mm: f32,
    pub page_height_mm: f32,
    pub margin_top_mm: f32,
    pub margin_bottom_mm: f32,
    pub margin_left_mm: f32,
    pub margin_right_mm: f32,
    pub card_width_mm: f32,
    pub card_height_mm: f32,
    pub rows: usize,
    pub columns: usize,
    pub row_spacing_mm: f32,
    pub column_spacing_mm: f32,
    /// Base font size (pt) for card fronts: the headword renders at this size and
    /// detail lines / the shrink-to-fit pass scale down from it. The `font_size_pt`
    /// alias keeps layouts saved before fronts and backs were sized independently
    /// loading (their single size becomes the front size).
    #[serde(alias = "font_size_pt")]
    pub front_font_size_pt: f32,
    /// Base font size (pt) for card backs. Defaults to the historical single-size
    /// value so older layouts/decks without it still load.
    #[serde(default = "default_font_size_pt")]
    pub back_font_size_pt: f32,
    /// Two-sided printing / flip mode. Defaults to long-edge for backward
    /// compatibility with layouts/decks saved before this field existed.
    #[serde(default)]
    pub duplex: Duplex,
    /// Back-face registration offset for compensating duplex printer feed shift.
    #[serde(default)]
    pub duplex_calibration: DuplexCalibration,
}

/// The historical single flashcard font size (pt), now the default for each side.
fn default_font_size_pt() -> f32 {
    12.0
}

impl Default for FlashcardOptions {
    fn default() -> Self {
        Self {
            page_width_mm: 215.9,
            page_height_mm: 279.4,
            margin_top_mm: 10.0,
            margin_bottom_mm: 10.0,
            margin_left_mm: 10.0,
            margin_right_mm: 10.0,
            card_width_mm: 63.5,
            card_height_mm: 88.9,
            rows: 2,
            columns: 2,
            row_spacing_mm: 5.0,
            column_spacing_mm: 5.0,
            front_font_size_pt: default_font_size_pt(),
            back_font_size_pt: default_font_size_pt(),
            duplex: Duplex::LongEdge,
            duplex_calibration: DuplexCalibration::ZERO,
        }
    }
}

impl FlashcardOptions {
    pub fn validate(&self) -> Result<()> {
        if self.rows == 0 {
            return Err(FlashcardError::Pdf("rows must be at least 1".into()));
        }
        if self.columns == 0 {
            return Err(FlashcardError::Pdf("columns must be at least 1".into()));
        }
        if self.card_width_mm <= 0.0 {
            return Err(FlashcardError::Pdf("card width must be positive".into()));
        }
        if self.card_height_mm <= 0.0 {
            return Err(FlashcardError::Pdf("card height must be positive".into()));
        }
        if self.front_font_size_pt <= 0.0 {
            return Err(FlashcardError::Pdf(
                "front font size must be positive".into(),
            ));
        }
        if self.back_font_size_pt <= 0.0 {
            return Err(FlashcardError::Pdf(
                "back font size must be positive".into(),
            ));
        }
        if self.page_width_mm <= 0.0 || self.page_height_mm <= 0.0 {
            return Err(FlashcardError::Pdf(
                "page dimensions must be positive".into(),
            ));
        }
        if !self.duplex_calibration.is_finite() {
            return Err(FlashcardError::Pdf(
                "duplex calibration offsets must be finite".into(),
            ));
        }
        Ok(())
    }

    /// Compute how many `(rows, columns)` of the configured card size fit inside
    /// the printable page area (page minus margins), using the configured spacing.
    pub fn fit_grid_for_card_size(&self) -> (usize, usize) {
        let available_width = self.page_width_mm - self.margin_left_mm - self.margin_right_mm;
        let available_height = self.page_height_mm - self.margin_top_mm - self.margin_bottom_mm;

        let columns = ((available_width + self.column_spacing_mm)
            / (self.card_width_mm + self.column_spacing_mm))
            .floor()
            .max(1.0) as usize;
        let rows = ((available_height + self.row_spacing_mm)
            / (self.card_height_mm + self.row_spacing_mm))
            .floor()
            .max(1.0) as usize;
        (rows, columns)
    }

    /// Compute the `(card_width_mm, card_height_mm)` that evenly fills the
    /// printable page area for the configured `rows` and `columns`.
    pub fn card_size_for_grid(&self) -> (f32, f32) {
        let available_width = self.page_width_mm - self.margin_left_mm - self.margin_right_mm;
        let available_height = self.page_height_mm - self.margin_top_mm - self.margin_bottom_mm;

        let card_width_mm = if self.columns > 0 {
            (available_width - (self.columns - 1) as f32 * self.column_spacing_mm)
                / self.columns as f32
        } else {
            available_width
        };
        let card_height_mm = if self.rows > 0 {
            (available_height - (self.rows - 1) as f32 * self.row_spacing_mm) / self.rows as f32
        } else {
            available_height
        };
        (card_width_mm, card_height_mm)
    }

    pub fn apply_printer_profile(&mut self, profile: &pj_units::PrinterProfile) {
        let (w, h) = profile.paper.dimensions_mm();
        self.page_width_mm = w;
        self.page_height_mm = h;
        let m = profile.unprintable_margins;
        self.margin_top_mm = (m.top.mm() as f32).max(8.0);
        self.margin_bottom_mm = (m.bottom.mm() as f32).max(8.0);
        self.margin_left_mm = (m.left.mm() as f32).max(8.0);
        self.margin_right_mm = (m.right.mm() as f32).max(8.0);
        if profile.auto_duplex {
            self.duplex = match profile.duplex_flip {
                FlipAxis::LongEdge => Duplex::LongEdge,
                FlipAxis::ShortEdge => Duplex::ShortEdge,
            };
        }
        self.duplex_calibration = profile.duplex_calibration;
    }
}
