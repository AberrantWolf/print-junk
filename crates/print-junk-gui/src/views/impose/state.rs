use pdf_impose::{ImpositionJobOptions, ImpositionPlan, PreflightIssue};

use super::super::ViewerState;

#[derive(Default)]
pub struct ImposeState {
    pub options: ImpositionJobOptions,
    pub plan: Option<ImpositionPlan>,
    pub preflight_issues: Vec<PreflightIssue>,
    pub migration_notice: Option<String>,
    pub preview_viewer: Option<ViewerState>,
    pub needs_regeneration: bool,
}
