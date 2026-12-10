//! Desktop project snapshots and portable, atomic archives.
//! No GUI state, renderer handles, or command queues are serialized.
//!
//! Feature flags (`imposition`, `typesetting`, `flashcards`) allow each studio
//! binary (`pj-impose`, `pj-typeset`, `pj-cards`) to depend only on its own
//! domain crate without pulling Typst into offline imposition or card tools.

#[cfg(feature = "full")]
mod archive;
mod migration;
#[cfg(feature = "full")]
mod session_migration;
mod settings;
mod studio;

#[cfg(feature = "full")]
pub use archive::{read_file, write_file};
#[cfg(feature = "full")]
pub use migration::{from_json, from_session_ron};
#[cfg(any(feature = "typesetting", feature = "flashcards"))]
pub use settings::*;
pub use studio::*;

#[cfg(feature = "full")]
use pj_imposition::ImpositionJobOptions;
#[cfg(feature = "full")]
use serde::{Deserialize, Serialize};

pub const PROJECT_EXTENSION: &str = "pjproj";
pub const PROJECT_VERSION: u32 = 7;

#[cfg(feature = "full")]
#[derive(Serialize)]
pub struct ProjectRef<'a> {
    pub version: u32,
    pub flashcards: &'a FlashcardSettings,
    pub impose: &'a ImpositionJobOptions,
    pub typesetting: &'a TypesettingSettings,
}

#[cfg(feature = "full")]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectSummary {
    pub title: Option<String>,
    pub modules: Vec<String>,
    pub source_badges: Vec<String>,
}

#[cfg(feature = "full")]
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
            || typesetting.retired_ebook_source.is_some()
        {
            modules.push("Authoring".into());
        }
        let title = (!typesetting.config.doc_title.trim().is_empty())
            .then(|| typesetting.config.doc_title.clone());
        if typesetting.retired_ebook_source.is_some() {
            source_badges.push("Ebook conversion retired".into());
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

#[cfg(feature = "full")]
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppProject {
    pub version: u32,
    pub summary: ProjectSummary,
    pub flashcards: FlashcardSettings,
    pub impose: ImpositionJobOptions,
    pub typesetting: TypesettingSettings,
}

#[cfg(feature = "full")]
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

#[cfg(feature = "full")]
pub fn capture(project: &ProjectRef<'_>) -> AppProject {
    AppProject {
        version: PROJECT_VERSION,
        summary: ProjectSummary::from_project(project),
        flashcards: project.flashcards.clone(),
        impose: project.impose.clone(),
        typesetting: project.typesetting.clone(),
    }
}

#[cfg(feature = "full")]
pub fn input_fingerprint(project: &ProjectRef<'_>) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    let mut settings = serde_json::to_value(project).expect("project settings are serializable");
    if let Some(typesetting) = settings["typesetting"].as_object_mut() {
        for key in ["workspace", "preview_visible", "watch_source_file"] {
            typesetting.remove(key);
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
    if let Some(import) = &project.typesetting.import {
        std::sync::Arc::as_ptr(&import.payload).hash(&mut hasher);
        std::sync::Arc::as_ptr(&import.raw_assets).hash(&mut hasher);
    }
    hasher.finish()
}

pub(crate) fn invalid_data(error: impl ToString) -> std::io::Error {
    let message = error.to_string();
    drop(error);
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}

#[cfg(all(test, feature = "full"))]
mod tests;
