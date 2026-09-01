//! Version-first schema selection and lossless legacy edit migration.
use crate::{
    AppProject, FlashcardSettings, PROJECT_VERSION, ProjectSummary, TypesettingSettings,
    invalid_data, session_migration,
};
use serde::Deserialize;

pub fn from_json(json: &str) -> Result<AppProject, serde_json::Error> {
    let value = migrate_manifest(json)?;
    let mut project: AppProject = serde_json::from_value(value)?;
    normalize_typesetting(&mut project.typesetting);
    Ok(project)
}

/// Eframe uses RON, whose enum representation cannot be migrated through a
/// generic JSON value. Probe versions first, then decode the matching schema.
pub fn from_session_ron(ron: &str) -> std::io::Result<AppProject> {
    #[derive(Deserialize)]
    struct ImpositionVersion {
        version: u32,
    }
    #[derive(Deserialize)]
    struct Versions {
        version: u32,
        impose: ImpositionVersion,
    }
    #[derive(Deserialize)]
    struct LegacySession {
        #[serde(default)]
        summary: ProjectSummary,
        flashcards: FlashcardSettings,
        impose: pdf_impose::LegacyImpositionJobV2,
        typesetting: TypesettingSettings,
    }
    let versions: Versions = ron::from_str(ron).map_err(invalid_data)?;
    if !(3..=PROJECT_VERSION).contains(&versions.version) {
        return Err(invalid_data(
            "unsupported automatic session version; open and resave it in the originating application version",
        ));
    }
    let normalized = session_migration::page_start_values(ron);
    let ron = &normalized;
    let mut project = match versions.impose.version {
        2 => {
            let old: LegacySession = ron::from_str(ron).map_err(invalid_data)?;
            AppProject {
                version: PROJECT_VERSION,
                summary: old.summary,
                flashcards: old.flashcards,
                impose: old.impose.migrate().map_err(invalid_data)?,
                typesetting: old.typesetting,
            }
        }
        pdf_impose::PRODUCTION_CONFIG_VERSION => ron::from_str(ron).map_err(invalid_data)?,
        _ => {
            return Err(invalid_data(
                "unsupported imposition settings in automatic session; review finished size and bleed in the originating application version",
            ));
        }
    };
    project.version = PROJECT_VERSION;
    normalize_typesetting(&mut project.typesetting);
    Ok(project)
}

pub(crate) fn migrate_manifest(json: &str) -> Result<serde_json::Value, serde_json::Error> {
    use serde::de::Error as _;
    let mut value: serde_json::Value = serde_json::from_str(json)?;
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if !(3..=u64::from(PROJECT_VERSION)).contains(&version) {
        return Err(serde_json::Error::custom(
            "unsupported project version; open and resave it in the originating version before upgrading",
        ));
    }
    if value["impose"]["version"].as_u64() == Some(2) {
        pdf_impose::migrate_v2_production(&mut value["impose"]["production"])
            .map_err(serde_json::Error::custom)?;
        value["impose"]["version"] = pdf_impose::PRODUCTION_CONFIG_VERSION.into();
    } else if value["impose"]["version"].as_u64()
        != Some(u64::from(pdf_impose::PRODUCTION_CONFIG_VERSION))
    {
        return Err(serde_json::Error::custom(
            "unsupported imposition configuration in project; open and resave in its originating version, then explicitly review finished size and bleed",
        ));
    }
    if let Some(typesetting) = value
        .get_mut("typesetting")
        .and_then(serde_json::Value::as_object_mut)
    {
        let retired_source = typesetting
            .remove("publication")
            .and_then(|publication| publication.get("source").cloned())
            .and_then(|source| source.as_str().map(str::to_owned));
        typesetting.remove("edit_plan");
        typesetting.remove("structure_inspector_open");
        if typesetting
            .get("workspace")
            .and_then(serde_json::Value::as_str)
            == Some("structure")
        {
            typesetting.insert("workspace".into(), "source".into());
        }
        if typesetting
            .get("format")
            .and_then(serde_json::Value::as_str)
            == Some("Epub")
        {
            typesetting.insert("format".into(), "Markdown".into());
        }
        if retired_source.is_some()
            && typesetting
                .get("retired_ebook_source")
                .is_none_or(serde_json::Value::is_null)
        {
            typesetting.insert(
                "retired_ebook_source".into(),
                retired_source.map_or(serde_json::Value::Null, serde_json::Value::String),
            );
        }
    }
    value["version"] = PROJECT_VERSION.into();
    Ok(value)
}

pub(crate) fn normalize_typesetting(typesetting: &mut TypesettingSettings) {
    if typesetting.workspace == crate::TypesettingWorkspace::LegacyStructure {
        typesetting.workspace = crate::TypesettingWorkspace::Source;
    }
}
