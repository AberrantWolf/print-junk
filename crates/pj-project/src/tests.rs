use super::*;
use std::io::Write as _;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};
fn to_json(project: &ProjectRef<'_>) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(project)
}
use pdf_typeset::InputFormat;

#[test]
fn session_versions_are_read_before_schema_and_legacy_defaults_are_explicit() {
    #[derive(Serialize)]
    struct LegacySession<'a> {
        version: u32,
        flashcards: &'a FlashcardSettings,
        impose: pdf_impose::LegacyImpositionJobV2,
        typesetting: &'a TypesettingSettings,
    }
    let flashcards = FlashcardSettings::default();
    let typesetting = TypesettingSettings::default();
    let mut impose = ImpositionJobOptions::default();
    impose.production.press_margins = pdf_impose::PressMargins::Manual(pdf_units::Insets::uniform(
        pdf_units::Length::from_mm(11.0),
    ));
    let mut legacy = serde_json::to_value(&impose).unwrap();
    legacy["version"] = 2.into();
    legacy["production"]
        .as_object_mut()
        .unwrap()
        .remove("signatures");
    legacy["production"]["sheets_per_signature"] = 4.into();
    let old = LegacySession {
        version: 5,
        flashcards: &flashcards,
        impose: serde_json::from_value(legacy).unwrap(),
        typesetting: &typesetting,
    };
    let old_ron = ron::to_string(&old).unwrap();
    // The old enum serializer emitted these names without string quotes.
    let old_ron = old_ron
        .replace("\"continue\"", "continue")
        .replace("\"recto\"", "recto");
    let restored = from_session_ron(&old_ron).unwrap();
    assert_eq!(restored.version, PROJECT_VERSION);
    assert_eq!(
        restored.impose.production.signatures.policy,
        pdf_impose::SignaturePolicy::PadToSize
    );
    assert_eq!(restored.impose.production.signatures.maximum_sheets, 4);
    assert_eq!(
        restored.impose.production.press_margins,
        impose.production.press_margins
    );
    assert!(restored.impose.production.press_margins_need_review);
    let current = ron::to_string(&project_ref(&flashcards, &impose, &typesetting)).unwrap();
    assert_eq!(
        from_session_ron(&current)
            .unwrap()
            .impose
            .production
            .signatures
            .policy,
        pdf_impose::SignaturePolicy::Balanced
    );
    let Err(error) =
        from_session_ron("(version: 99, impose: (version: 99), future_schema: Some(Broken))")
    else {
        panic!("future session accepted");
    };
    assert!(error.to_string().contains("unsupported automatic session"));
}

#[test]
fn reports_do_not_dirty_inputs_but_approvals_and_editable_text_do() {
    let flashcards = FlashcardSettings::default();
    let impose = ImpositionJobOptions::default();
    let mut typesetting = TypesettingSettings {
        publication: Some(PublicationSource::default()),
        ..TypesettingSettings::default()
    };
    let original = input_fingerprint(&project_ref(&flashcards, &impose, &typesetting));
    typesetting.workspace = TypesettingWorkspace::Output;
    typesetting.preview_visible = !typesetting.preview_visible;
    assert_eq!(
        input_fingerprint(&project_ref(&flashcards, &impose, &typesetting)),
        original
    );
    typesetting
        .publication
        .as_mut()
        .unwrap()
        .accepted_fallbacks
        .push("specific-finding".into());
    let approved = input_fingerprint(&project_ref(&flashcards, &impose, &typesetting));
    assert_ne!(approved, original);
    typesetting.source_text = "edit during save".into();
    assert_ne!(
        input_fingerprint(&project_ref(&flashcards, &impose, &typesetting)),
        approved
    );
}

#[test]
fn snapshots_preserve_editable_and_shared_import_payloads() {
    let flashcards = FlashcardSettings::default();
    let impose = ImpositionJobOptions::default();
    let mut typesetting = TypesettingSettings {
        source_text: "unsaved editable buffer".into(),
        import: Some(ImportedSource {
            payload: std::sync::Arc::new("embedded import".into()),
            raw_assets: std::sync::Arc::new(vec![("image".into(), vec![1, 2, 3])]),
            ..ImportedSource::default()
        }),
        ..TypesettingSettings::default()
    };
    let snapshot = capture(&project_ref(&flashcards, &impose, &typesetting));
    assert_eq!(snapshot.typesetting.source_text, "unsaved editable buffer");
    let original = typesetting.import.as_ref().unwrap();
    let captured = snapshot.typesetting.import.as_ref().unwrap();
    assert!(std::sync::Arc::ptr_eq(&original.payload, &captured.payload));
    assert!(std::sync::Arc::ptr_eq(
        &original.raw_assets,
        &captured.raw_assets
    ));
    typesetting.source_text = "new edits during save".into();
    assert_eq!(snapshot.typesetting.source_text, "unsaved editable buffer");
}

#[test]
fn portable_archive_restores_an_unsaved_editable_buffer() {
    let flashcards = FlashcardSettings {
        paste_text: "front\tback".into(),
        ..FlashcardSettings::default()
    };
    let impose = ImpositionJobOptions::default();
    let typesetting = TypesettingSettings {
        source_text: "portable unsaved text".into(),
        ..TypesettingSettings::default()
    };
    let path =
        std::env::temp_dir().join(format!("print-junk-editable-{}.pjproj", std::process::id()));
    write_file(&path, &project_ref(&flashcards, &impose, &typesetting)).unwrap();
    let restored = read_file(&path).unwrap();
    assert_eq!(restored.typesetting.source_text, "portable unsaved text");
    assert_eq!(restored.flashcards.paste_text, "front\tback");
    std::fs::remove_file(path).unwrap();
}

fn project_ref<'a>(
    flashcards: &'a FlashcardSettings,
    impose: &'a ImpositionJobOptions,
    typesetting: &'a TypesettingSettings,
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
    let flashcards = FlashcardSettings {
        csv_path: "/tmp/cards.csv".to_string(),
        ..Default::default()
    };
    let impose = ImpositionJobOptions::default();
    let typesetting = TypesettingSettings {
        source_path: Some("/tmp/book.md".into()),
        source_text: "EDITABLE SECRET".into(),
        import: Some(ImportedSource {
            source: "https://example.test/book".into(),
            payload: "IMPORTED SECRET".to_string().into(),
            raw_assets: vec![("same.png".into(), b"SAME BYTES".to_vec())].into(),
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
    let flashcards = FlashcardSettings::default();
    let impose = ImpositionJobOptions::default();
    let typesetting = TypesettingSettings {
        import: Some(ImportedSource {
            source: "book.xhtml".into(),
            payload: "SAME BYTES".to_string().into(),
            kind: InputFormat::Html,
            raw_assets: vec![("cover.bin".into(), b"SAME BYTES".to_vec())].into(),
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
    assert_eq!(import.payload.as_str(), "SAME BYTES");
    assert_eq!(import.raw_assets[0].1, b"SAME BYTES");
}

#[test]
fn portable_archive_can_leave_imports_as_references() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("reference-only.pjproj");
    let flashcards = FlashcardSettings::default();
    let impose = ImpositionJobOptions::default();
    let typesetting = TypesettingSettings {
        include_imported_sources: false,
        import: Some(ImportedSource {
            source: "https://example.test/book".into(),
            payload: "not embedded".to_string().into(),
            raw_assets: vec![("asset".into(), vec![1, 2, 3])].into(),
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
    let flashcards = FlashcardSettings::default();
    let impose = ImpositionJobOptions::default();
    let typesetting = TypesettingSettings {
        publication: Some(PublicationSource {
            source: "/missing/book.epub".into(),
            source_bytes: b"PK EPUB SOURCE".to_vec().into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    write_file(&path, &project_ref(&flashcards, &impose, &typesetting)).unwrap();
    let loaded = read_file(&path).unwrap();
    assert_eq!(
        loaded
            .typesetting
            .publication
            .unwrap()
            .source_bytes
            .as_slice(),
        b"PK EPUB SOURCE"
    );
}

#[test]
fn reads_legacy_v3_json_and_retains_imposition() {
    let flashcards = FlashcardSettings::default();
    let mut impose = ImpositionJobOptions::default();
    impose.production.signatures.maximum_sheets = 7;
    let typesetting = TypesettingSettings {
        import: Some(ImportedSource {
            source: "x".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut value = serde_json::to_value(project_ref(&flashcards, &impose, &typesetting)).unwrap();
    value["version"] = 3.into();
    value["typesetting"]["import"]["html"] = "<p>x</p>".into();
    value["typesetting"]["import"]["raw_assets"] = serde_json::json!([]);
    let loaded = from_json(&serde_json::to_string(&value).unwrap()).unwrap();
    assert_eq!(loaded.impose.production.signatures.maximum_sheets, 7);
    assert_eq!(
        loaded.typesetting.import.unwrap().payload.as_str(),
        "<p>x</p>"
    );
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
