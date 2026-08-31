//! Validated content-addressed ZIP blobs and atomic archive publication.
use crate::migration::{migrate_manifest, migrate_structure_edits};
use crate::{
    AppProject, FlashcardSettings, PROJECT_VERSION, ProjectRef, ProjectSummary,
    TypesettingSettings, from_json, invalid_data,
};
use pdf_impose::ImpositionJobOptions;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    io::{Cursor, Read, Write},
    path::Path,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};
const MANIFEST_NAME: &str = "project.json";
const MAX_MANIFEST_SIZE: u64 = 16 * 1024 * 1024;
const MAX_BLOB_SIZE: u64 = 512 * 1024 * 1024;
const MAX_TOTAL_SIZE: u64 = 1024 * 1024 * 1024;

#[derive(Serialize)]
struct ArchiveManifest<'a> {
    version: u32,
    summary: ProjectSummary,
    flashcards: &'a FlashcardSettings,
    impose: &'a ImpositionJobOptions,
    typesetting: &'a TypesettingSettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    embedded_import: Option<EmbeddedImport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    embedded_publication: Option<BlobRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    embedded_editable: Option<BlobRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    embedded_flashcards: Option<BlobRef>,
}

#[derive(Deserialize)]
#[serde(default)]
struct OwnedArchiveManifest {
    version: u32,
    summary: ProjectSummary,
    flashcards: FlashcardSettings,
    impose: ImpositionJobOptions,
    typesetting: TypesettingSettings,
    embedded_import: Option<EmbeddedImport>,
    embedded_publication: Option<BlobRef>,
    embedded_editable: Option<BlobRef>,
    embedded_flashcards: Option<BlobRef>,
}

impl Default for OwnedArchiveManifest {
    fn default() -> Self {
        Self {
            version: PROJECT_VERSION,
            summary: ProjectSummary::default(),
            flashcards: FlashcardSettings::default(),
            impose: ImpositionJobOptions::default(),
            typesetting: TypesettingSettings::default(),
            embedded_import: None,
            embedded_publication: None,
            embedded_editable: None,
            embedded_flashcards: None,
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

pub fn read_file(path: &Path) -> std::io::Result<AppProject> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_TOTAL_SIZE + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_TOTAL_SIZE {
        return Err(invalid_data("project file exceeds the supported size"));
    }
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
        .take(MAX_MANIFEST_SIZE + 1)
        .read_to_string(&mut manifest_json)?;
    if manifest_json.len() as u64 > MAX_MANIFEST_SIZE {
        return Err(invalid_data("decoded project manifest is too large"));
    }
    let mut manifest: OwnedArchiveManifest =
        serde_json::from_value(migrate_manifest(&manifest_json).map_err(invalid_data)?)
            .map_err(invalid_data)?;

    if let Some(embedded) = manifest.embedded_import.take() {
        let Some(session) = manifest.typesetting.import.as_mut() else {
            return Err(invalid_data(
                "project has embedded import blobs but no import descriptor",
            ));
        };
        if let Some(payload) = embedded.payload {
            session.payload = String::from_utf8(read_blob(&mut archive, &payload)?)
                .map_err(invalid_data)?
                .into();
        }
        session.raw_assets = embedded
            .assets
            .into_iter()
            .map(|asset| Ok((asset.name, read_blob(&mut archive, &asset.blob)?)))
            .collect::<std::io::Result<Vec<_>>>()?
            .into();
    }
    if let Some(blob) = manifest.embedded_publication.take() {
        let Some(session) = manifest.typesetting.publication.as_mut() else {
            return Err(invalid_data(
                "project has an embedded publication but no source descriptor",
            ));
        };
        session.source_bytes = read_blob(&mut archive, &blob)?.into();
    }
    if let Some(blob) = manifest.embedded_editable.take() {
        manifest.typesetting.source_text =
            String::from_utf8(read_blob(&mut archive, &blob)?).map_err(invalid_data)?;
    }
    if let Some(blob) = manifest.embedded_flashcards.take() {
        manifest.flashcards.paste_text =
            String::from_utf8(read_blob(&mut archive, &blob)?).map_err(invalid_data)?;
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
    let mut blobs = HashMap::<String, &[u8]>::new();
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
        embedded_flashcards: (project.typesetting.include_imported_sources
            && !project.flashcards.paste_text.is_empty())
        .then(|| store_blob(&mut blobs, project.flashcards.paste_text.as_bytes())),
        embedded_editable: (project.typesetting.include_imported_sources
            && !project.typesetting.source_text.is_empty())
        .then(|| store_blob(&mut blobs, project.typesetting.source_text.as_bytes())),
        embedded_publication: project
            .typesetting
            .include_imported_sources
            .then_some(project.typesetting.publication.as_ref())
            .flatten()
            .filter(|session| !session.source_bytes.is_empty())
            .map(|session| store_blob(&mut blobs, &session.source_bytes)),
    };
    let json = serde_json::to_vec_pretty(&manifest).map_err(std::io::Error::other)?;
    if json.len() as u64 > MAX_MANIFEST_SIZE
        || blobs
            .values()
            .any(|bytes| bytes.len() as u64 > MAX_BLOB_SIZE)
    {
        return Err(invalid_data(
            "project exceeds the portable manifest/blob size limits",
        ));
    }
    let total = blobs
        .values()
        .try_fold(json.len() as u64, |total, bytes| {
            total.checked_add(bytes.len() as u64)
        })
        .ok_or_else(|| invalid_data("project size overflow"))?;
    if total > MAX_TOTAL_SIZE {
        return Err(invalid_data(
            "project exceeds the portable archive size limit",
        ));
    }

    pj_storage::atomic_write(path, |file| {
        let mut zip = ZipWriter::new(file);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file(MANIFEST_NAME, options)
            .map_err(std::io::Error::other)?;
        zip.write_all(&json)?;
        let mut hashes: Vec<_> = blobs.into_iter().collect();
        hashes.sort_by(|left, right| left.0.cmp(&right.0));
        for (hash, bytes) in hashes {
            zip.start_file(format!("blobs/{hash}"), options)
                .map_err(std::io::Error::other)?;
            zip.write_all(bytes)?;
        }
        zip.finish().map_err(std::io::Error::other)?;
        Ok(())
    })
}

fn store_blob<'a>(blobs: &mut HashMap<String, &'a [u8]>, bytes: &'a [u8]) -> BlobRef {
    let sha256 = hex_digest(bytes);
    blobs.entry(sha256.clone()).or_insert(bytes);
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
    let entry = archive
        .by_name(&format!("blobs/{}", blob.sha256))
        .map_err(|_| invalid_data(format!("missing project blob: {}", blob.sha256)))?;
    if entry.size() != blob.size || entry.size() > MAX_BLOB_SIZE {
        return Err(invalid_data(format!(
            "project blob size does not match: {}",
            blob.sha256
        )));
    }
    let mut bytes = Vec::with_capacity(blob.size as usize);
    entry.take(blob.size + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != blob.size {
        return Err(invalid_data(
            "decoded project blob size does not match its manifest",
        ));
    }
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
