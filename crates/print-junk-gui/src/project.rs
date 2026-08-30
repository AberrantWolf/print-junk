//! Project save/restore.
//!
//! Explicit `.pjproj` files are portable ZIP containers. Automatic eframe
//! persistence uses [`ProjectRef`] directly and therefore contains references
//! and settings only.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{Cursor, Read, Write};
use std::path::Path;

use pdf_async_runtime::ImpositionJobOptions;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use crate::views::{FlashcardState, TypesettingState};

pub const PROJECT_EXTENSION: &str = "pjproj";
pub const PROJECT_VERSION: u32 = 5;
const MANIFEST_NAME: &str = "project.json";
const MAX_MANIFEST_SIZE: u64 = 16 * 1024 * 1024;
const MAX_BLOB_SIZE: u64 = 512 * 1024 * 1024;
const MAX_TOTAL_SIZE: u64 = 1024 * 1024 * 1024;

#[derive(Serialize)]
pub struct ProjectRef<'a> {
    pub version: u32,
    pub flashcards: &'a FlashcardState,
    pub impose: &'a ImpositionJobOptions,
    pub typesetting: &'a TypesettingState,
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
    pub flashcards: FlashcardState,
    pub impose: ImpositionJobOptions,
    pub typesetting: TypesettingState,
}

#[derive(Serialize)]
struct ArchiveManifest<'a> {
    version: u32,
    summary: ProjectSummary,
    flashcards: &'a FlashcardState,
    impose: &'a ImpositionJobOptions,
    typesetting: &'a TypesettingState,
    #[serde(skip_serializing_if = "Option::is_none")]
    embedded_import: Option<EmbeddedImport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    embedded_publication: Option<BlobRef>,
}

#[derive(Deserialize)]
#[serde(default)]
struct OwnedArchiveManifest {
    version: u32,
    summary: ProjectSummary,
    flashcards: FlashcardState,
    impose: ImpositionJobOptions,
    typesetting: TypesettingState,
    embedded_import: Option<EmbeddedImport>,
    embedded_publication: Option<BlobRef>,
}

impl Default for OwnedArchiveManifest {
    fn default() -> Self {
        Self {
            version: PROJECT_VERSION,
            summary: ProjectSummary::default(),
            flashcards: FlashcardState::default(),
            impose: ImpositionJobOptions::default(),
            typesetting: TypesettingState::default(),
            embedded_import: None,
            embedded_publication: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct EmbeddedImport {
    payload: Option<BlobRef>,
    assets: Vec<NamedBlob>,
}

#[derive(Clone, Serialize, Deserialize)]
struct NamedBlob {
    name: String,
    blob: BlobRef,
}

#[derive(Clone, Serialize, Deserialize)]
struct BlobRef {
    sha256: String,
    size: u64,
}

#[cfg(test)]
fn to_json(project: &ProjectRef<'_>) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(project)
}

pub fn from_json(json: &str) -> Result<AppProject, serde_json::Error> {
    let mut project: AppProject = serde_json::from_str(json)?;
    if project.version < 3 {
        project.impose = ImpositionJobOptions::default();
    }
    migrate_structure_edits(&mut project.typesetting);
    Ok(project)
}

fn migrate_structure_edits(typesetting: &mut TypesettingState) {
    if !typesetting.edit_plan.operations.is_empty() {
        return;
    }
    let overrides = typesetting
        .publication
        .as_mut()
        .map(|session| std::mem::take(&mut session.overrides))
        .or_else(|| {
            typesetting
                .import
                .as_ref()
                .map(|session| session.overrides.clone())
        })
        .unwrap_or_default();
    for (id, section) in overrides {
        let target = pj_document::StructureId::new(id);
        if section.hidden {
            typesetting
                .edit_plan
                .push(pj_document::PublicationEdit::SetIncluded {
                    target: target.clone(),
                    included: false,
                });
        }
        if section.page_start.is_some() {
            typesetting
                .edit_plan
                .push(pj_document::PublicationEdit::SetPageStart {
                    target,
                    value: section.page_start,
                });
        }
    }
}

pub fn read_file(path: &Path) -> std::io::Result<AppProject> {
    let bytes = std::fs::read(path)?;
    if !bytes.starts_with(b"PK\x03\x04") {
        let json = std::str::from_utf8(&bytes).map_err(invalid_data)?;
        return from_json(json).map_err(invalid_data);
    }

    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(invalid_data)?;
    let mut total_size = 0_u64;
    let mut names = HashSet::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(invalid_data)?;
        total_size = total_size
            .checked_add(entry.size())
            .ok_or_else(|| invalid_data("project expands beyond the supported size"))?;
        if total_size > MAX_TOTAL_SIZE {
            return Err(invalid_data("project expands beyond the supported size"));
        }
        let name = entry.name();
        if !safe_entry_name(name) {
            return Err(invalid_data(format!("unsafe project entry: {name}")));
        }
        if !names.insert(name.to_owned()) {
            return Err(invalid_data(format!("duplicate project entry: {name}")));
        }
        if name == MANIFEST_NAME && entry.size() > MAX_MANIFEST_SIZE {
            return Err(invalid_data("project manifest is too large"));
        }
        if name.starts_with("blobs/") && entry.size() > MAX_BLOB_SIZE {
            return Err(invalid_data(format!("project blob is too large: {name}")));
        }
    }

    let mut manifest_json = String::new();
    archive
        .by_name(MANIFEST_NAME)
        .map_err(|_| invalid_data("project.json is missing"))?
        .read_to_string(&mut manifest_json)?;
    let mut manifest: OwnedArchiveManifest =
        serde_json::from_str(&manifest_json).map_err(invalid_data)?;

    if let Some(embedded) = manifest.embedded_import.take() {
        let Some(session) = manifest.typesetting.import.as_mut() else {
            return Err(invalid_data(
                "project has embedded import blobs but no import descriptor",
            ));
        };
        if let Some(payload) = embedded.payload {
            session.payload =
                String::from_utf8(read_blob(&mut archive, &payload)?).map_err(invalid_data)?;
        }
        session.raw_assets = embedded
            .assets
            .into_iter()
            .map(|asset| Ok((asset.name, read_blob(&mut archive, &asset.blob)?)))
            .collect::<std::io::Result<_>>()?;
    }
    if let Some(blob) = manifest.embedded_publication.take() {
        let Some(session) = manifest.typesetting.publication.as_mut() else {
            return Err(invalid_data(
                "project has an embedded publication but no source descriptor",
            ));
        };
        session.source_bytes = read_blob(&mut archive, &blob)?;
    }

    let mut project = AppProject {
        version: manifest.version,
        summary: manifest.summary,
        flashcards: manifest.flashcards,
        impose: manifest.impose,
        typesetting: manifest.typesetting,
    };
    migrate_structure_edits(&mut project.typesetting);
    Ok(project)
}

pub fn write_file(path: &Path, project: &ProjectRef<'_>) -> std::io::Result<()> {
    let mut blobs = HashMap::<String, Vec<u8>>::new();
    let embedded_import = project
        .typesetting
        .include_imported_sources
        .then_some(project.typesetting.import.as_ref())
        .flatten()
        .map(|session| {
            let payload = (!session.payload.is_empty())
                .then(|| store_blob(&mut blobs, session.payload.as_bytes()));
            let assets = session
                .raw_assets
                .iter()
                .map(|(name, bytes)| NamedBlob {
                    name: name.clone(),
                    blob: store_blob(&mut blobs, bytes),
                })
                .collect();
            EmbeddedImport { payload, assets }
        });
    let manifest = ArchiveManifest {
        version: PROJECT_VERSION,
        summary: ProjectSummary::from_project(project),
        flashcards: project.flashcards,
        impose: project.impose,
        typesetting: project.typesetting,
        embedded_import,
        embedded_publication: project
            .typesetting
            .include_imported_sources
            .then_some(project.typesetting.publication.as_ref())
            .flatten()
            .filter(|session| !session.source_bytes.is_empty())
            .map(|session| store_blob(&mut blobs, &session.source_bytes)),
    };
    let json = serde_json::to_vec_pretty(&manifest).map_err(std::io::Error::other)?;

    let file = std::fs::File::create(path)?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file(MANIFEST_NAME, options)
        .map_err(std::io::Error::other)?;
    zip.write_all(&json)?;
    let mut hashes: Vec<_> = blobs.into_iter().collect();
    hashes.sort_by(|left, right| left.0.cmp(&right.0));
    for (hash, bytes) in hashes {
        zip.start_file(format!("blobs/{hash}"), options)
            .map_err(std::io::Error::other)?;
        zip.write_all(&bytes)?;
    }
    zip.finish().map_err(std::io::Error::other)?;
    Ok(())
}

fn store_blob(blobs: &mut HashMap<String, Vec<u8>>, bytes: &[u8]) -> BlobRef {
    let sha256 = hex_digest(bytes);
    blobs
        .entry(sha256.clone())
        .or_insert_with(|| bytes.to_vec());
    BlobRef {
        sha256,
        size: bytes.len() as u64,
    }
}

fn read_blob<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    blob: &BlobRef,
) -> std::io::Result<Vec<u8>> {
    if blob.sha256.len() != 64 || !blob.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(invalid_data("project contains an invalid blob hash"));
    }
    let mut entry = archive
        .by_name(&format!("blobs/{}", blob.sha256))
        .map_err(|_| invalid_data(format!("missing project blob: {}", blob.sha256)))?;
    if entry.size() != blob.size || entry.size() > MAX_BLOB_SIZE {
        return Err(invalid_data(format!(
            "project blob size does not match: {}",
            blob.sha256
        )));
    }
    let mut bytes = Vec::with_capacity(blob.size as usize);
    entry.read_to_end(&mut bytes)?;
    if hex_digest(&bytes) != blob.sha256 {
        return Err(invalid_data(format!(
            "project blob hash does not match: {}",
            blob.sha256
        )));
    }
    Ok(bytes)
}

fn hex_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest
        .iter()
        .fold(String::with_capacity(64), |mut output, byte| {
            write!(output, "{byte:02x}").expect("writing to a String cannot fail");
            output
        })
}

fn safe_entry_name(name: &str) -> bool {
    name == MANIFEST_NAME
        || name.strip_prefix("blobs/").is_some_and(|hash| {
            hash.len() == 64
                && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                && !hash.contains('/')
        })
}

fn invalid_data(error: impl ToString) -> std::io::Error {
    let message = error.to_string();
    drop(error);
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdf_typeset::InputFormat;

    fn project_ref<'a>(
        flashcards: &'a FlashcardState,
        impose: &'a ImpositionJobOptions,
        typesetting: &'a TypesettingState,
    ) -> ProjectRef<'a> {
        ProjectRef {
            version: PROJECT_VERSION,
            flashcards,
            impose,
            typesetting,
        }
    }

    #[test]
    fn auto_persistence_contains_references_but_not_content() {
        let flashcards = FlashcardState {
            csv_path: "/tmp/cards.csv".to_string(),
            ..Default::default()
        };
        let impose = ImpositionJobOptions::default();
        let typesetting = TypesettingState {
            source_path: Some("/tmp/book.md".into()),
            source_text: "EDITABLE SECRET".into(),
            import: Some(crate::views::ImportSession {
                source: "https://example.test/book".into(),
                payload: "IMPORTED SECRET".into(),
                raw_assets: vec![("same.png".into(), b"SAME BYTES".to_vec())],
                ..Default::default()
            }),
            ..Default::default()
        };
        let json = to_json(&project_ref(&flashcards, &impose, &typesetting)).unwrap();
        assert!(json.contains("/tmp/book.md"));
        assert!(json.contains("https://example.test/book"));
        assert!(!json.contains("EDITABLE SECRET"));
        assert!(!json.contains("IMPORTED SECRET"));
        assert!(!json.contains("SAME BYTES"));
    }

    #[test]
    fn portable_archive_round_trip_and_deduplicates_blobs() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("book.pjproj");
        let flashcards = FlashcardState::default();
        let impose = ImpositionJobOptions::default();
        let typesetting = TypesettingState {
            import: Some(crate::views::ImportSession {
                source: "book.xhtml".into(),
                payload: "SAME BYTES".into(),
                kind: InputFormat::Html,
                raw_assets: vec![("cover.bin".into(), b"SAME BYTES".to_vec())],
                ..Default::default()
            }),
            ..Default::default()
        };
        write_file(&path, &project_ref(&flashcards, &impose, &typesetting)).unwrap();

        let file = std::fs::File::open(&path).unwrap();
        let archive = ZipArchive::new(file).unwrap();
        assert_eq!(archive.len(), 2, "manifest plus one deduplicated blob");

        let loaded = read_file(&path).unwrap();
        let import = loaded.typesetting.import.unwrap();
        assert_eq!(import.payload, "SAME BYTES");
        assert_eq!(import.raw_assets[0].1, b"SAME BYTES");
    }

    #[test]
    fn portable_archive_can_leave_imports_as_references() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("reference-only.pjproj");
        let flashcards = FlashcardState::default();
        let impose = ImpositionJobOptions::default();
        let typesetting = TypesettingState {
            include_imported_sources: false,
            import: Some(crate::views::ImportSession {
                source: "https://example.test/book".into(),
                payload: "not embedded".into(),
                raw_assets: vec![("asset".into(), vec![1, 2, 3])],
                ..Default::default()
            }),
            ..Default::default()
        };
        write_file(&path, &project_ref(&flashcards, &impose, &typesetting)).unwrap();
        let archive = ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(
            archive.len(),
            1,
            "reference-only project has only its manifest"
        );
        let loaded = read_file(&path).unwrap();
        let import = loaded.typesetting.import.unwrap();
        assert_eq!(import.source, "https://example.test/book");
        assert!(import.payload.is_empty());
    }

    #[test]
    fn portable_archive_restores_embedded_publication_source() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("epub.pjproj");
        let flashcards = FlashcardState::default();
        let impose = ImpositionJobOptions::default();
        let typesetting = TypesettingState {
            publication: Some(crate::views::PublicationSession {
                source: "/missing/book.epub".into(),
                source_bytes: b"PK EPUB SOURCE".to_vec(),
                ..Default::default()
            }),
            ..Default::default()
        };
        write_file(&path, &project_ref(&flashcards, &impose, &typesetting)).unwrap();
        let loaded = read_file(&path).unwrap();
        assert_eq!(
            loaded.typesetting.publication.unwrap().source_bytes,
            b"PK EPUB SOURCE"
        );
    }

    #[test]
    fn reads_legacy_v3_json_and_retains_imposition() {
        let flashcards = FlashcardState::default();
        let mut impose = ImpositionJobOptions::default();
        impose.production.sheets_per_signature = 7;
        let typesetting = TypesettingState {
            import: Some(crate::views::ImportSession {
                source: "x".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut value =
            serde_json::to_value(project_ref(&flashcards, &impose, &typesetting)).unwrap();
        value["version"] = 3.into();
        value["typesetting"]["import"]["html"] = "<p>x</p>".into();
        value["typesetting"]["import"]["raw_assets"] = serde_json::json!([]);
        let loaded = from_json(&serde_json::to_string(&value).unwrap()).unwrap();
        assert_eq!(loaded.impose.production.sheets_per_signature, 7);
        assert_eq!(loaded.typesetting.import.unwrap().payload, "<p>x</p>");
    }

    #[test]
    fn rejects_archive_traversal() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("bad.pjproj");
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = ZipWriter::new(file);
        zip.start_file("../project.json", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"{}").unwrap();
        zip.finish().unwrap();
        let Err(error) = read_file(&path) else {
            panic!("unsafe archive was accepted");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
}
