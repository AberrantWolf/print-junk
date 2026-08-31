//! Desktop project snapshots and portable, atomic archives.
//! No GUI state, renderer handles, or command queues are serialized.
use pdf_impose::ImpositionJobOptions;
use serde::{Deserialize, Serialize};
mod archive;
mod migration;
mod session_migration;
mod settings;
pub use archive::{read_file, write_file};
pub use migration::{from_json, from_session_ron};
pub use settings::*;
pub const PROJECT_EXTENSION: &str = "pjproj";
pub const PROJECT_VERSION: u32 = 6;

#[derive(Serialize)]
pub struct ProjectRef<'a> {
    pub version: u32,
    pub flashcards: &'a FlashcardSettings,
    pub impose: &'a ImpositionJobOptions,
    pub typesetting: &'a TypesettingSettings,
}

/// Lightweight manifest data used by Home and recent-project inspection without
/// inflating embedded source blobs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectSummary {
    pub title: Option<String>,
    pub modules: Vec<String>,
    pub source_badges: Vec<String>,
}

impl ProjectSummary {
    pub fn from_project(project: &ProjectRef<'_>) -> Self {
        let mut modules = Vec::new();
        let mut source_badges = Vec::new();
        if !project.flashcards.csv_path.is_empty() || !project.flashcards.column_roles.is_empty() {
            modules.push("Flashcards".into());
        }
        if !project.impose.input_files.is_empty() {
            modules.push("Imposition".into());
        }
        let typesetting = project.typesetting;
        if typesetting.source_path.is_some()
            || typesetting.import.is_some()
            || typesetting.publication.is_some()
        {
            modules.push("Typesetting".into());
        }
        let title = typesetting
            .publication
            .as_ref()
            .and_then(|session| session.publication.as_deref())
            .and_then(|publication| publication.metadata.title.clone())
            .or_else(|| {
                (!typesetting.config.doc_title.trim().is_empty())
                    .then(|| typesetting.config.doc_title.clone())
            });
        if let Some(session) = &typesetting.publication {
            source_badges.push("EPUB".into());
            source_badges.push(match session.style_mode {
                pj_document::StyleMode::Publisher => "Publisher styling".into(),
                pj_document::StyleMode::Retypeset => "Retypeset".into(),
            });
            if let Some(publication) = &session.publication {
                source_badges.push(if publication.is_mixed_layout() {
                    "Mixed layout".into()
                } else if publication
                    .reading_order
                    .iter()
                    .any(|item| item.layout == pj_document::LayoutIntent::Fixed)
                {
                    "Fixed layout".into()
                } else {
                    "Reflowable".into()
                });
            }
        } else if let Some(import) = &typesetting.import {
            source_badges.push(format!("{:?}", import.kind));
        } else if typesetting.source_path.is_some() {
            source_badges.push(format!("{:?}", typesetting.format));
        }
        Self {
            title,
            modules,
            source_badges,
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppProject {
    pub version: u32,
    pub summary: ProjectSummary,
    pub flashcards: FlashcardSettings,
    pub impose: ImpositionJobOptions,
    pub typesetting: TypesettingSettings,
}

impl AppProject {
    pub fn as_project_ref(&self) -> ProjectRef<'_> {
        ProjectRef {
            version: self.version,
            flashcards: &self.flashcards,
            impose: &self.impose,
            typesetting: &self.typesetting,
        }
    }
}

pub fn capture(project: &ProjectRef<'_>) -> AppProject {
    AppProject {
        version: PROJECT_VERSION,
        summary: ProjectSummary::from_project(project),
        flashcards: project.flashcards.clone(),
        impose: project.impose.clone(),
        typesetting: project.typesetting.clone(),
    }
}

/// Dirty state belongs to editable inputs and approvals, not preview reports
/// or which inspector happens to be open. Large immutable payloads are shared
/// in snapshots, so their identity can be compared without hashing every frame.
pub fn input_fingerprint(project: &ProjectRef<'_>) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    let mut settings = serde_json::to_value(project).expect("project settings are serializable");
    if let Some(typesetting) = settings["typesetting"].as_object_mut() {
        for key in ["workspace", "preview_visible", "structure_inspector_open"] {
            typesetting.remove(key);
        }
        if let Some(publication) = typesetting
            .get_mut("publication")
            .and_then(serde_json::Value::as_object_mut)
        {
            publication.remove("diagnostics");
            publication.remove("fallback_findings");
        }
        if let Some(import) = typesetting
            .get_mut("import")
            .and_then(serde_json::Value::as_object_mut)
        {
            import.remove("asset_report");
        }
    }
    settings.hash(&mut hasher);
    project.typesetting.source_text.hash(&mut hasher);
    project.flashcards.paste_text.hash(&mut hasher);
    if let Some(session) = &project.typesetting.publication {
        std::sync::Arc::as_ptr(&session.source_bytes).hash(&mut hasher);
    }
    if let Some(import) = &project.typesetting.import {
        std::sync::Arc::as_ptr(&import.payload).hash(&mut hasher);
        std::sync::Arc::as_ptr(&import.raw_assets).hash(&mut hasher);
    }
    hasher.finish()
}

fn invalid_data(error: impl ToString) -> std::io::Error {
    let message = error.to_string();
    drop(error);
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests;
