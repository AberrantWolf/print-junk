use pdf_impose::{ImpositionOptions, ImpositionStatistics};

use super::super::ViewerState;

#[derive(Default)]
pub struct ImposeState {
    pub options: ImpositionOptions,
    pub preview_page_count: usize,
    pub stats: Option<ImpositionStatistics>,
    pub preview_viewer: Option<ViewerState>,
    pub needs_regeneration: bool,
    /// Number of signatures shown in the current preview (None if no preview)
    pub preview_signatures_shown: Option<usize>,
    /// Total signatures in the full imposition (None if no preview)
    pub preview_total_signatures: Option<usize>,
}
