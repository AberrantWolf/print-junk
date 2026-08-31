//! UI snapshot capture and project-job coordination. Archive schemas,
//! migrations, validation and atomic I/O belong to pj-project.
use crate::views::{FlashcardState, TypesettingState};
pub use pj_project::{
    AppProject, PROJECT_EXTENSION, PROJECT_VERSION, ProjectSummary, from_session_ron,
};
use serde::Serialize;
mod adapters;
pub mod io_worker;

#[derive(Serialize)]
pub struct ProjectRef<'a> {
    pub version: u32,
    pub flashcards: &'a FlashcardState,
    pub impose: &'a pdf_impose::ImpositionJobOptions,
    pub typesetting: &'a TypesettingState,
}

pub fn capture(project: &ProjectRef<'_>) -> AppProject {
    capture_inputs(project, true)
}

fn capture_inputs(project: &ProjectRef<'_>, include_editable: bool) -> AppProject {
    let mut snapshot = AppProject {
        version: PROJECT_VERSION,
        summary: ProjectSummary::default(),
        flashcards: adapters::flashcard_settings(project.flashcards, include_editable),
        impose: project.impose.clone(),
        typesetting: adapters::typesetting_settings(project.typesetting, include_editable),
    };
    snapshot.summary = ProjectSummary::from_project(&snapshot.as_project_ref());
    snapshot
}

/// Automatic persistence uses the same DTO schema but never embeds payloads.
pub fn session_settings(project: &ProjectRef<'_>) -> AppProject {
    capture_inputs(project, false)
}

pub fn summary(project: &ProjectRef<'_>) -> ProjectSummary {
    capture_inputs(project, false).summary
}

pub fn input_fingerprint(project: &ProjectRef<'_>) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let settings = capture_inputs(project, false);
    let mut hasher = DefaultHasher::new();
    pj_project::input_fingerprint(&settings.as_project_ref()).hash(&mut hasher);
    project.typesetting.source_text.hash(&mut hasher);
    project.flashcards.paste_text.hash(&mut hasher);
    hasher.finish()
}
