//! Single-purpose studio project archives (`.pjimpose`, `.pjtypeset`, `.pjcards`)
//! with transparent one-way import from legacy `.pjproj` v3..v7 archives.

use crate::invalid_data;
use serde::{Deserialize, Serialize};
#[cfg(any(feature = "typesetting", feature = "flashcards", feature = "full"))]
use sha2::{Digest, Sha256};
#[cfg(any(feature = "typesetting", feature = "flashcards", feature = "full"))]
use std::fmt::Write as _;
use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read, Write},
    path::Path,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

pub const IMPOSE_EXTENSION: &str = "pjimpose";
pub const TYPESET_EXTENSION: &str = "pjtypeset";
pub const CARDS_EXTENSION: &str = "pjcards";
pub const STUDIO_ARCHIVE_VERSION: u32 = 8;

const MANIFEST_NAME: &str = "project.json";
const MAX_MANIFEST_SIZE: u64 = 16 * 1024 * 1024;
const MAX_BLOB_SIZE: u64 = 512 * 1024 * 1024;
const MAX_TOTAL_SIZE: u64 = 1024 * 1024 * 1024;

#[cfg(any(feature = "typesetting", feature = "flashcards", feature = "full"))]
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct BlobRef {
    pub sha256: String,
    pub size: u64,
}

#[cfg(any(feature = "typesetting", feature = "full"))]
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct NamedBlob {
    pub name: String,
    pub blob: BlobRef,
}

#[cfg(any(feature = "typesetting", feature = "full"))]
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct EmbeddedImport {
    pub payload: Option<BlobRef>,
    pub assets: Vec<NamedBlob>,
}

struct OpenArchive {
    manifest: serde_json::Value,
    #[cfg(any(feature = "typesetting", feature = "flashcards", feature = "full"))]
    zip: Option<ZipArchive<Cursor<Vec<u8>>>>,
}

fn open_validated_archive(path: &Path) -> std::io::Result<OpenArchive> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_TOTAL_SIZE + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_TOTAL_SIZE {
        return Err(invalid_data("project file exceeds the supported size"));
    }
    if !bytes.starts_with(b"PK\x03\x04") {
        let manifest: serde_json::Value = serde_json::from_slice(&bytes).map_err(invalid_data)?;
        return Ok(OpenArchive {
            manifest,
            #[cfg(any(feature = "typesetting", feature = "flashcards", feature = "full"))]
            zip: None,
        });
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
        let name = entry.name().map_err(invalid_data)?;
        let name = name.as_ref();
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
    let manifest: serde_json::Value = serde_json::from_str(&manifest_json).map_err(invalid_data)?;
    #[cfg(not(any(feature = "typesetting", feature = "flashcards", feature = "full")))]
    let _ = archive;
    Ok(OpenArchive {
        manifest,
        #[cfg(any(feature = "typesetting", feature = "flashcards", feature = "full"))]
        zip: Some(archive),
    })
}

fn write_validated_archive(
    path: &Path,
    manifest_json: &[u8],
    blobs: HashMap<String, &[u8]>,
) -> std::io::Result<()> {
    if manifest_json.len() as u64 > MAX_MANIFEST_SIZE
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
        .try_fold(manifest_json.len() as u64, |total, bytes| {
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
        zip.write_all(manifest_json)?;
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

#[cfg(any(feature = "typesetting", feature = "flashcards", feature = "full"))]
pub(crate) fn store_blob<'a>(blobs: &mut HashMap<String, &'a [u8]>, bytes: &'a [u8]) -> BlobRef {
    let sha256 = hex_digest(bytes);
    blobs.entry(sha256.clone()).or_insert(bytes);
    BlobRef {
        sha256,
        size: bytes.len() as u64,
    }
}

#[cfg(any(feature = "typesetting", feature = "flashcards", feature = "full"))]
pub(crate) fn read_blob<R: Read + std::io::Seek>(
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

#[cfg(any(feature = "typesetting", feature = "flashcards", feature = "full"))]
fn hex_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest
        .iter()
        .fold(String::with_capacity(64), |mut output, byte| {
            write!(output, "{byte:02x}").expect("writing to a String cannot fail");
            output
        })
}

pub(crate) fn safe_entry_name(name: &str) -> bool {
    name == MANIFEST_NAME
        || name.strip_prefix("blobs/").is_some_and(|hash| {
            hash.len() == 64
                && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                && !hash.contains('/')
        })
}

// =============================================================================
// 1. Imposition Studio Project (`.pjimpose`)
// =============================================================================

#[cfg(feature = "imposition")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImposeProject {
    pub version: u32,
    pub title: Option<String>,
    pub watch_sources: bool,
    pub job: pj_imposition::ImpositionJobOptions,
}

#[cfg(feature = "imposition")]
impl Default for ImposeProject {
    fn default() -> Self {
        Self {
            version: STUDIO_ARCHIVE_VERSION,
            title: None,
            watch_sources: true,
            job: pj_imposition::ImpositionJobOptions::default(),
        }
    }
}

#[cfg(feature = "imposition")]
pub fn write_impose_project(path: &Path, project: &ImposeProject) -> std::io::Result<()> {
    #[derive(Serialize)]
    struct Manifest<'a> {
        kind: &'static str,
        version: u32,
        title: &'a Option<String>,
        watch_sources: bool,
        job: &'a pj_imposition::ImpositionJobOptions,
    }
    let json = serde_json::to_vec_pretty(&Manifest {
        kind: "impose",
        version: STUDIO_ARCHIVE_VERSION,
        title: &project.title,
        watch_sources: project.watch_sources,
        job: &project.job,
    })
    .map_err(std::io::Error::other)?;
    write_validated_archive(path, &json, HashMap::new())
}

#[cfg(feature = "imposition")]
pub fn read_impose_project(path: &Path) -> std::io::Result<ImposeProject> {
    let opened = open_validated_archive(path)?;
    let v = opened.manifest;
    if v.get("kind").and_then(serde_json::Value::as_str) == Some("impose") {
        let job_bytes = serde_json::to_vec(&v["job"]).map_err(invalid_data)?;
        let job = pj_imposition::ImpositionJobOptions::from_json_bytes(&job_bytes)
            .map_err(invalid_data)?;
        return Ok(ImposeProject {
            version: STUDIO_ARCHIVE_VERSION,
            title: v
                .get("title")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            watch_sources: v
                .get("watch_sources")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
            job,
        });
    }
    // Legacy `.pjproj` v3..v7 archive containing an `impose` section:
    if let Some(impose_val) = v.get("impose") {
        let job_bytes = serde_json::to_vec(impose_val).map_err(invalid_data)?;
        let job = pj_imposition::ImpositionJobOptions::from_json_bytes(&job_bytes)
            .map_err(invalid_data)?;
        return Ok(ImposeProject {
            version: STUDIO_ARCHIVE_VERSION,
            title: v
                .get("summary")
                .and_then(|s| s.get("title"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            watch_sources: true,
            job,
        });
    }
    // Standalone `ImpositionJobOptions` JSON file:
    let raw = serde_json::to_vec(&v).map_err(invalid_data)?;
    let job = pj_imposition::ImpositionJobOptions::from_json_bytes(&raw).map_err(invalid_data)?;
    Ok(ImposeProject {
        version: STUDIO_ARCHIVE_VERSION,
        title: None,
        watch_sources: true,
        job,
    })
}

// =============================================================================
// 2. Typeset Studio Project (`.pjtypeset`)
// =============================================================================

#[cfg(feature = "typesetting")]
#[derive(Clone, Serialize, Deserialize)]
pub struct TypesetProject {
    pub version: u32,
    pub settings: crate::TypesettingSettings,
}

#[cfg(feature = "typesetting")]
impl Default for TypesetProject {
    fn default() -> Self {
        Self {
            version: STUDIO_ARCHIVE_VERSION,
            settings: crate::TypesettingSettings::default(),
        }
    }
}

#[cfg(feature = "typesetting")]
pub fn write_typeset_project(path: &Path, project: &TypesetProject) -> std::io::Result<()> {
    #[derive(Serialize)]
    struct Manifest<'a> {
        kind: &'static str,
        version: u32,
        settings: &'a crate::TypesettingSettings,
        #[serde(skip_serializing_if = "Option::is_none")]
        embedded_import: Option<EmbeddedImport>,
        #[serde(skip_serializing_if = "Option::is_none")]
        embedded_editable: Option<BlobRef>,
    }
    let mut blobs = HashMap::<String, &[u8]>::new();
    let ts = &project.settings;
    let embedded_import = ts
        .include_imported_sources
        .then_some(ts.import.as_ref())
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
    let embedded_editable = (ts.include_imported_sources && !ts.source_text.is_empty())
        .then(|| store_blob(&mut blobs, ts.source_text.as_bytes()));
    let json = serde_json::to_vec_pretty(&Manifest {
        kind: "typeset",
        version: STUDIO_ARCHIVE_VERSION,
        settings: ts,
        embedded_import,
        embedded_editable,
    })
    .map_err(std::io::Error::other)?;
    write_validated_archive(path, &json, blobs)
}

#[cfg(feature = "typesetting")]
pub fn read_typeset_project(path: &Path) -> std::io::Result<TypesetProject> {
    let mut opened = open_validated_archive(path)?;
    let mut v = opened.manifest;
    let ts_val = if v.get("kind").and_then(serde_json::Value::as_str) == Some("typeset") {
        v.get_mut("settings")
            .ok_or_else(|| invalid_data("missing typeset settings"))?
            .take()
    } else if let Some(legacy_ts) = v.get_mut("typesetting") {
        let mut taken = legacy_ts.take();
        crate::migration::migrate_typesetting_value(&mut taken);
        taken
    } else {
        return Err(invalid_data("file is not a typeset project"));
    };

    let mut settings: crate::TypesettingSettings =
        serde_json::from_value(ts_val).map_err(invalid_data)?;
    crate::migration::normalize_typesetting(&mut settings);

    if let Some(zip) = opened.zip.as_mut() {
        if let Some(emb_val) = v.get("embedded_import").filter(|x| !x.is_null()) {
            let embedded: EmbeddedImport =
                serde_json::from_value(emb_val.clone()).map_err(invalid_data)?;
            let Some(session) = settings.import.as_mut() else {
                return Err(invalid_data(
                    "project has embedded import blobs but no import descriptor",
                ));
            };
            if let Some(payload) = embedded.payload {
                session.payload = String::from_utf8(read_blob(zip, &payload)?)
                    .map_err(invalid_data)?
                    .into();
            }
            session.raw_assets = embedded
                .assets
                .into_iter()
                .map(|asset| Ok((asset.name, read_blob(zip, &asset.blob)?)))
                .collect::<std::io::Result<Vec<_>>>()?
                .into();
        }
        if let Some(edit_val) = v.get("embedded_editable").filter(|x| !x.is_null()) {
            let blob: BlobRef = serde_json::from_value(edit_val.clone()).map_err(invalid_data)?;
            settings.source_text =
                String::from_utf8(read_blob(zip, &blob)?).map_err(invalid_data)?;
        }
    }

    Ok(TypesetProject {
        version: STUDIO_ARCHIVE_VERSION,
        settings,
    })
}

// =============================================================================
// 3. Cards Studio Project (`.pjcards`)
// =============================================================================

#[cfg(feature = "flashcards")]
#[derive(Clone, Serialize, Deserialize)]
pub struct CardsProject {
    pub version: u32,
    pub title: Option<String>,
    pub watch_csv: bool,
    pub settings: crate::FlashcardSettings,
}

#[cfg(feature = "flashcards")]
impl Default for CardsProject {
    fn default() -> Self {
        Self {
            version: STUDIO_ARCHIVE_VERSION,
            title: None,
            watch_csv: true,
            settings: crate::FlashcardSettings::default(),
        }
    }
}

#[cfg(feature = "flashcards")]
pub fn write_cards_project(path: &Path, project: &CardsProject) -> std::io::Result<()> {
    #[derive(Serialize)]
    struct Manifest<'a> {
        kind: &'static str,
        version: u32,
        title: &'a Option<String>,
        watch_csv: bool,
        settings: &'a crate::FlashcardSettings,
        #[serde(skip_serializing_if = "Option::is_none")]
        embedded_flashcards: Option<BlobRef>,
    }
    let mut blobs = HashMap::<String, &[u8]>::new();
    let embedded_flashcards = (!project.settings.paste_text.is_empty())
        .then(|| store_blob(&mut blobs, project.settings.paste_text.as_bytes()));
    let json = serde_json::to_vec_pretty(&Manifest {
        kind: "cards",
        version: STUDIO_ARCHIVE_VERSION,
        title: &project.title,
        watch_csv: project.watch_csv,
        settings: &project.settings,
        embedded_flashcards,
    })
    .map_err(std::io::Error::other)?;
    write_validated_archive(path, &json, blobs)
}

#[cfg(feature = "flashcards")]
pub fn read_cards_project(path: &Path) -> std::io::Result<CardsProject> {
    let mut opened = open_validated_archive(path)?;
    let mut v = opened.manifest;
    let fc_val = if v.get("kind").and_then(serde_json::Value::as_str) == Some("cards") {
        v.get_mut("settings")
            .ok_or_else(|| invalid_data("missing cards settings"))?
            .take()
    } else if let Some(legacy_fc) = v.get_mut("flashcards") {
        legacy_fc.take()
    } else {
        return Err(invalid_data("file is not a cards project"));
    };

    let mut settings: crate::FlashcardSettings =
        serde_json::from_value(fc_val).map_err(invalid_data)?;
    if let Some(zip) = opened.zip.as_mut()
        && let Some(fc_blob_val) = v.get("embedded_flashcards").filter(|x| !x.is_null())
    {
        let blob: BlobRef = serde_json::from_value(fc_blob_val.clone()).map_err(invalid_data)?;
        settings.paste_text = String::from_utf8(read_blob(zip, &blob)?).map_err(invalid_data)?;
    }

    Ok(CardsProject {
        version: STUDIO_ARCHIVE_VERSION,
        title: v
            .get("title")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        watch_csv: v
            .get("watch_csv")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        settings,
    })
}

#[cfg(all(test, feature = "full"))]
mod studio_tests {
    use super::*;

    #[test]
    fn single_studio_archives_round_trip_and_import_legacy_pjproj() {
        let dir = tempfile::tempdir().expect("tempdir");

        // 1. ImposeProject round-trip
        let mut impose = ImposeProject {
            title: Some("Octavo Pamphlet".into()),
            watch_sources: false,
            ..ImposeProject::default()
        };
        impose.job.input_files = vec!["book.pdf".into()];
        impose.job.production.direction = pj_imposition::BindingDirection::RightToLeft;
        let impose_path = dir.path().join("book.pjimpose");
        write_impose_project(&impose_path, &impose).expect("write pjimpose");
        let loaded_impose = read_impose_project(&impose_path).expect("read pjimpose");
        assert_eq!(loaded_impose.title.as_deref(), Some("Octavo Pamphlet"));
        assert!(!loaded_impose.watch_sources);
        assert_eq!(
            loaded_impose.job.production.direction,
            pj_imposition::BindingDirection::RightToLeft
        );

        // 2. TypesetProject round-trip with embedded editable source & imported assets
        let mut typeset = TypesetProject::default();
        typeset.settings.source_text = "# Chapter 1\n\nHello pressroom.".into();
        typeset.settings.config.doc_title = "Pressroom Guide".into();
        typeset.settings.import = Some(crate::ImportedSource {
            source: "https://example.invalid/guide".into(),
            payload: "<p>Guide</p>".to_owned().into(),
            kind: pj_typesetting::InputFormat::Html,
            raw_assets: vec![("diagram.png".into(), vec![1, 2, 3, 4])].into(),
            overrides: HashMap::default(),
            asset_report: None,
        });
        let typeset_path = dir.path().join("guide.pjtypeset");
        write_typeset_project(&typeset_path, &typeset).expect("write pjtypeset");
        let loaded_typeset = read_typeset_project(&typeset_path).expect("read pjtypeset");
        assert_eq!(loaded_typeset.settings.config.doc_title, "Pressroom Guide");
        assert_eq!(
            loaded_typeset.settings.source_text,
            "# Chapter 1\n\nHello pressroom."
        );
        let imp = loaded_typeset.settings.import.expect("embedded import");
        assert_eq!(imp.payload.as_str(), "<p>Guide</p>");
        assert_eq!(imp.raw_assets.len(), 1);

        // 3. CardsProject round-trip with embedded pasted rows
        let mut cards = CardsProject {
            title: Some("Kanji Deck".into()),
            watch_csv: true,
            ..CardsProject::default()
        };
        cards.settings.paste_text = "本\tbook\n紙\tpaper\n".into();
        let cards_path = dir.path().join("kanji.pjcards");
        write_cards_project(&cards_path, &cards).expect("write pjcards");
        let loaded_cards = read_cards_project(&cards_path).expect("read pjcards");
        assert_eq!(loaded_cards.title.as_deref(), Some("Kanji Deck"));
        assert_eq!(loaded_cards.settings.paste_text, "本\tbook\n紙\tpaper\n");

        // 4. Legacy `.pjproj` v7 archive imports transparently into each studio tool
        let legacy_path = dir.path().join("legacy.pjproj");
        crate::write_file(
            &legacy_path,
            &crate::ProjectRef {
                version: crate::PROJECT_VERSION,
                flashcards: &cards.settings,
                impose: &impose.job,
                typesetting: &typeset.settings,
            },
        )
        .expect("write legacy pjproj");

        let imp_from_legacy = read_impose_project(&legacy_path).expect("import impose from pjproj");
        assert_eq!(imp_from_legacy.job.input_files.len(), 1);
        assert_eq!(imp_from_legacy.title.as_deref(), Some("Pressroom Guide"));

        let ts_from_legacy =
            read_typeset_project(&legacy_path).expect("import typeset from pjproj");
        assert_eq!(
            ts_from_legacy.settings.source_text,
            "# Chapter 1\n\nHello pressroom."
        );

        let cards_from_legacy = read_cards_project(&legacy_path).expect("import cards from pjproj");
        assert_eq!(
            cards_from_legacy.settings.paste_text,
            "本\tbook\n紙\tpaper\n"
        );
    }
}
