use pdf_impose::{ImpositionJobOptions, ImpositionPlan, PreflightIssue};

use super::super::ViewerState;

pub struct ImposeState {
    pub options: ImpositionJobOptions,
    pub plan: Option<ImpositionPlan>,
    pub preflight_issues: Vec<PreflightIssue>,
    pub migration_notice: Option<String>,
    pub preview_viewer: Option<ViewerState>,
    pub needs_regeneration: bool,
    pub bleed_linked: bool,
    pub press_sheet_custom: bool,
    pub preview_revision: u64,
    pub preview_generation: Option<u64>,
}

impl Default for ImposeState {
    fn default() -> Self {
        Self {
            options: ImpositionJobOptions::default(),
            plan: None,
            preflight_issues: Vec::new(),
            migration_notice: None,
            preview_viewer: None,
            needs_regeneration: false,
            bleed_linked: true,
            press_sheet_custom: false,
            preview_revision: 0,
            preview_generation: None,
        }
    }
}

impl ImposeState {
    pub fn invalidate_preview(&mut self) {
        self.needs_regeneration = true;
        self.preview_revision = self.preview_revision.wrapping_add(1);
    }
}
