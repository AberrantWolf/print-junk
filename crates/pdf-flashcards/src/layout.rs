//! Single source of truth for flashcard grid geometry and duplex mirroring.

use crate::{Duplex, FlashcardOptions, FlashcardWarning};

const FIT_TOLERANCE_MM: f32 = 0.01;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardCell {
    pub row: usize,
    pub column: usize,
    pub front_origin_mm: (f32, f32),
    pub back_origin_mm: Option<(f32, f32)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FlashcardLayoutPlan {
    pub cells: Vec<CardCell>,
    pub cards_per_sheet: usize,
    pub sheet_count: usize,
    pub pdf_page_count: usize,
    pub leftover_slots: usize,
    pub double_sided: bool,
    pub grid_size_mm: (f32, f32),
    pub warnings: Vec<FlashcardWarning>,
}

impl FlashcardOptions {
    pub fn plan_layout(&self, card_count: usize) -> FlashcardLayoutPlan {
        let cards_per_sheet = (self.rows * self.columns).max(1);
        let sheet_count = card_count.div_ceil(cards_per_sheet);
        let double_sided = self.duplex != Duplex::OneSided;
        let grid_width = self.columns as f32 * self.card_width_mm
            + self.columns.saturating_sub(1) as f32 * self.column_spacing_mm;
        let grid_height = self.rows as f32 * self.card_height_mm
            + self.rows.saturating_sub(1) as f32 * self.row_spacing_mm;
        let mut warnings = Vec::new();
        if grid_width
            > self.page_width_mm - self.margin_left_mm - self.margin_right_mm + FIT_TOLERANCE_MM
        {
            warnings.push(FlashcardWarning::GridWiderThanPrintable);
        }
        if grid_height
            > self.page_height_mm - self.margin_top_mm - self.margin_bottom_mm + FIT_TOLERANCE_MM
        {
            warnings.push(FlashcardWarning::GridTallerThanPrintable);
        }
        let mut cells = Vec::with_capacity(cards_per_sheet);
        for row in 0..self.rows {
            for column in 0..self.columns {
                let x = self.margin_left_mm
                    + column as f32 * (self.card_width_mm + self.column_spacing_mm);
                let y = self.page_height_mm
                    - self.margin_top_mm
                    - (row + 1) as f32 * self.card_height_mm
                    - row as f32 * self.row_spacing_mm;
                let back = match self.duplex {
                    Duplex::LongEdge => Some((self.page_width_mm - x - self.card_width_mm, y)),
                    Duplex::ShortEdge => Some((x, self.page_height_mm - y - self.card_height_mm)),
                    Duplex::OneSided => None,
                };
                cells.push(CardCell {
                    row,
                    column,
                    front_origin_mm: (x, y),
                    back_origin_mm: back,
                });
            }
        }
        let leftover_slots = if card_count == 0 {
            0
        } else {
            (cards_per_sheet - 1) - (card_count - 1) % cards_per_sheet
        };
        FlashcardLayoutPlan {
            cells,
            cards_per_sheet,
            sheet_count,
            pdf_page_count: sheet_count * if double_sided { 2 } else { 1 },
            leftover_slots,
            double_sided,
            grid_size_mm: (grid_width, grid_height),
            warnings,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_edge_cells_mirror_around_page_center() {
        let options = FlashcardOptions::default();
        let plan = options.plan_layout(1);
        let cell = plan.cells[0];
        let back = cell.back_origin_mm.unwrap();
        assert!(
            (cell.front_origin_mm.0 + back.0 + options.card_width_mm - options.page_width_mm).abs()
                < 0.001
        );
    }
}
