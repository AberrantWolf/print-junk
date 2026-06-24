#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PaperType {
    Letter,
    Legal,
    A4,
    A5,
    Custom,
}

impl PaperType {
    pub fn dimensions_mm(&self) -> (f32, f32) {
        match self {
            PaperType::Legal => (215.9, 355.6),
            PaperType::A4 => (210.0, 297.0),
            PaperType::A5 => (148.0, 210.0),
            PaperType::Letter | PaperType::Custom => (215.9, 279.4),
        }
    }

    /// Reverse-map page dimensions (mm) back to a named paper type, falling back
    /// to [`PaperType::Custom`] when they don't match a known size. Used when
    /// loading a saved layout to restore the paper-type selection.
    pub fn from_dimensions_mm(width_mm: f32, height_mm: f32) -> Self {
        const TOLERANCE_MM: f32 = 0.5;
        for paper in [Self::Letter, Self::Legal, Self::A4, Self::A5] {
            let (w, h) = paper.dimensions_mm();
            if (w - width_mm).abs() < TOLERANCE_MM && (h - height_mm).abs() < TOLERANCE_MM {
                return paper;
            }
        }
        Self::Custom
    }

    pub fn name(&self) -> &'static str {
        match self {
            PaperType::Letter => "Letter",
            PaperType::Legal => "Legal",
            PaperType::A4 => "A4",
            PaperType::A5 => "A5",
            PaperType::Custom => "Custom",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MeasurementSystem {
    Inches,
    Millimeters,
    Points,
}

impl MeasurementSystem {
    pub fn name(&self) -> &'static str {
        match self {
            MeasurementSystem::Inches => "in",
            MeasurementSystem::Millimeters => "mm",
            MeasurementSystem::Points => "pt",
        }
    }

    pub fn to_mm(&self, value: f32) -> f32 {
        match self {
            MeasurementSystem::Inches => value * 25.4,
            MeasurementSystem::Millimeters => value,
            MeasurementSystem::Points => value * 0.352_778,
        }
    }

    pub fn from_mm(&self, value: f32) -> f32 {
        match self {
            MeasurementSystem::Inches => value / 25.4,
            MeasurementSystem::Millimeters => value,
            MeasurementSystem::Points => value / 0.352_778,
        }
    }
}

use crate::types::{FlashcardError, Result};

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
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
    pub font_size_pt: f32,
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
            columns: 3,
            row_spacing_mm: 5.0,
            column_spacing_mm: 5.0,
            font_size_pt: 12.0,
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
        if self.font_size_pt <= 0.0 {
            return Err(FlashcardError::Pdf("font size must be positive".into()));
        }
        if self.page_width_mm <= 0.0 || self.page_height_mm <= 0.0 {
            return Err(FlashcardError::Pdf(
                "page dimensions must be positive".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverse_maps_known_paper_sizes() {
        for paper in [
            PaperType::Letter,
            PaperType::Legal,
            PaperType::A4,
            PaperType::A5,
        ] {
            let (w, h) = paper.dimensions_mm();
            assert_eq!(PaperType::from_dimensions_mm(w, h), paper);
        }
    }

    #[test]
    fn reverse_maps_unknown_size_to_custom() {
        assert_eq!(
            PaperType::from_dimensions_mm(123.0, 456.0),
            PaperType::Custom
        );
    }
}
