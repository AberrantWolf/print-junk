//! Worker-side handlers for the typesetting mode. Typst compilation is CPU-bound,
//! so it runs on a blocking task rather than the async worker thread.

use std::path::PathBuf;
use std::sync::Arc;

use pdf_async_runtime::{
    InputFormat, PdfUpdate, SectionOverrides, Severity, SharedAssets, SharedOutline, SourceRef,
    TypesetCommand, TypesetConfig, TypesetInput, TypesetTarget, TypesetUpdate,
};

fn count_pdf_pages(bytes: &[u8]) -> usize {
    lopdf::Document::load_mem(bytes).map_or(0, |doc| doc.get_pages().len())
}

/// Convert a raw import payload with the importer its `kind` selects. `smart`
/// applies only to Markdown (typographic dashes/ellipses); HTML ignores it.
fn convert(
    kind: InputFormat,
    payload: &str,
    resolver: &dyn pdf_typeset::AssetResolver,
    options: &pdf_typeset::ConversionOptions,
) -> pdf_typeset::PreparedDocument {
    pdf_typeset::prepare(
        &TypesetInput {
            text: payload.to_string(),
            format: kind,
        },
        resolver,
        options,
    )
}

fn send_error(update_tx: &pdf_async_runtime::UpdateSender, message: String) {
    let _ = update_tx.send(PdfUpdate::Error { message });
}

pub async fn handle_load_editable(path: PathBuf, update_tx: &pdf_async_runtime::UpdateSender) {
    let read_path = path.clone();
    let result = tokio::task::spawn_blocking(move || {
        use std::io::Read as _;
        const MAX_EDITABLE_BYTES: u64 = 16 * 1024 * 1024;
        let mut text = String::new();
        std::fs::File::open(read_path)?
            .take(MAX_EDITABLE_BYTES + 1)
            .read_to_string(&mut text)?;
        if text.len() as u64 > MAX_EDITABLE_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "editable text exceeds 16 MiB; split the document or use the import workflow",
            ));
        }
        Ok::<_, std::io::Error>(text)
    })
    .await;
    match result {
        Ok(Ok(text)) => {
            let _ = update_tx.send(PdfUpdate::TypesetEditableLoaded { path, text });
        }
        Ok(Err(error)) => send_error(
            update_tx,
            format!("Could not read {}: {error}", path.display()),
        ),
        Err(error) => send_error(update_tx, format!("Text import worker failed: {error}")),
    }
}

pub async fn handle_publication(
    command: TypesetCommand,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    match command {
        TypesetCommand::Import {
            request_id,
            source,
            source_bytes,
            config,
            style_mode,
            experimental_fixed_layout,
        } => {
            let task = tokio::task::spawn_blocking(move || -> Result<_, String> {
                let embedded = source_bytes.is_some();
                let bytes = match source_bytes {
                    Some(bytes) => bytes,
                    None => Arc::new(
                        std::fs::read(&source)
                            .map_err(|error| format!("Could not read EPUB: {error}"))?,
                    ),
                };
                let imported = pdf_import::import_epub_bytes(
                    &bytes,
                    if embedded {
                        SourceRef::Embedded {
                            name: source.clone(),
                        }
                    } else {
                        SourceRef::Local {
                            path: source.clone(),
                        }
                    },
                )
                .map_err(|error| format!("EPUB import failed: {error}"))?;
                let publication = Arc::new(imported.publication);
                let rendered = pdf_typeset::typeset_publication(&pdf_typeset::TypesetRequest {
                    authorization: pj_document::OutputAuthorization::default(),
                    revision: request_id,
                    publication: publication.clone(),
                    edits: Arc::new(pdf_async_runtime::PublicationEditPlan::default()),
                    style_mode,
                    config,
                    overrides: SectionOverrides::new(),
                    experimental_fixed_layout,
                });
                let (pdf_bytes, page_count, diagnostics, anchors, page_labels, fallback_findings) =
                    match rendered {
                        Ok(output) => (
                            output.pdf,
                            output.page_count,
                            output.diagnostics,
                            output.anchors,
                            output.page_labels,
                            output.fallback_findings,
                        ),
                        Err(error) => {
                            let mut diagnostics = publication.diagnostics.clone();
                            diagnostics.push(pdf_async_runtime::Diagnostic {
                                severity: Severity::Error,
                                code: "publication-render-blocked".into(),
                                message: error.to_string(),
                                resource: None,
                                location: None,
                            });
                            (
                                Vec::new(),
                                0,
                                diagnostics,
                                Vec::new(),
                                Vec::new(),
                                Vec::new(),
                            )
                        }
                    };
                Ok((
                    source,
                    bytes,
                    publication,
                    pdf_bytes,
                    page_count,
                    diagnostics,
                    anchors,
                    page_labels,
                    fallback_findings,
                ))
            });
            match task.await {
                Ok(Ok((
                    source,
                    bytes,
                    publication,
                    pdf_bytes,
                    page_count,
                    diagnostics,
                    anchors,
                    page_labels,
                    fallback_findings,
                ))) => {
                    let _ = update_tx.send(PdfUpdate::Typeset(TypesetUpdate::Imported {
                        request_id,
                        fallback_findings,
                        source,
                        source_bytes: bytes,
                        publication,
                        style_mode,
                        diagnostics,
                        anchors,
                        page_labels,
                        pdf_bytes,
                        page_count,
                    }));
                }
                Ok(Err(message)) => send_error(update_tx, message),
                Err(error) => send_error(update_tx, format!("EPUB task panicked: {error}")),
            }
        }
        TypesetCommand::Render {
            request_id,
            accepted_fallbacks,
            publication,
            edits,
            config,
            style_mode,
            overrides,
            experimental_fixed_layout,
            target,
        } => {
            if !update_tx.should_execute() {
                return;
            }
            let task = tokio::task::spawn_blocking(move || {
                if !matches!(target, TypesetTarget::Preview)
                    && let Err(error) = pdf_import::validate_local_epub_snapshot(&publication)
                {
                    return (
                        target,
                        Err(pdf_typeset::TypesetError::Unsupported(error.to_string())),
                    );
                }
                let output = pdf_typeset::typeset_publication(&pdf_typeset::TypesetRequest {
                    authorization: pj_document::OutputAuthorization {
                        production: !matches!(target, TypesetTarget::Preview),
                        accepted_findings: accepted_fallbacks,
                    },
                    revision: request_id,
                    publication,
                    edits,
                    style_mode,
                    config,
                    overrides,
                    experimental_fixed_layout,
                });
                (target, output)
            });
            match task.await {
                Ok((target, Ok(output))) => match target {
                    TypesetTarget::Preview => {
                        let _ = update_tx.send(PdfUpdate::Typeset(TypesetUpdate::Rendered {
                            request_id,
                            fallback_findings: output.fallback_findings,
                            diagnostics: output.diagnostics,
                            anchors: output.anchors,
                            page_labels: output.page_labels,
                            pdf_bytes: output.pdf,
                            page_count: output.page_count,
                        }));
                    }
                    TypesetTarget::File(path) => match tokio::fs::write(&path, &output.pdf).await {
                        Ok(()) => {
                            let _ = update_tx.send(PdfUpdate::TypesetComplete { path });
                        }
                        Err(error) => {
                            send_error(update_tx, format!("Failed to write PDF: {error}"));
                        }
                    },
                    TypesetTarget::Impose => send_pdf_to_impose(output.pdf, update_tx).await,
                },
                Ok((TypesetTarget::Preview, Err(error))) => {
                    let _ = update_tx.send(PdfUpdate::Typeset(TypesetUpdate::Failed {
                        request_id,
                        diagnostics: vec![pdf_async_runtime::Diagnostic {
                            severity: Severity::Error,
                            code: "publication-render-failed".into(),
                            message: error.to_string(),
                            resource: None,
                            location: None,
                        }],
                    }));
                }
                Ok((_, Err(error))) => {
                    send_error(update_tx, format!("Typesetting failed: {error}"));
                }
                Err(error) => send_error(update_tx, format!("Typesetting task panicked: {error}")),
            }
        }
        TypesetCommand::RenderFocus {
            request_id,
            accepted_fallbacks,
            publication,
            edits,
            overrides,
            focus,
            config,
            style_mode,
            experimental_fixed_layout,
        } => {
            if !update_tx.is_current() {
                return;
            }
            let rendered_focus = focus.clone();
            let task = tokio::task::spawn_blocking(move || {
                pdf_typeset::typeset_publication_focus(
                    &pdf_typeset::TypesetRequest {
                        authorization: pj_document::OutputAuthorization {
                            production: false,
                            accepted_findings: accepted_fallbacks,
                        },
                        revision: request_id,
                        publication,
                        edits,
                        style_mode,
                        config,
                        overrides,
                        experimental_fixed_layout,
                    },
                    &rendered_focus,
                    1,
                )
            });
            match task.await {
                Ok(Ok(output)) => {
                    let focus_page = output
                        .anchors
                        .iter()
                        .find(|anchor| anchor.id == focus)
                        .map_or(0, |anchor| anchor.physical_page.saturating_sub(1));
                    let _ = update_tx.send(PdfUpdate::Typeset(TypesetUpdate::FocusRendered {
                        request_id,
                        focus,
                        pdf_bytes: output.pdf,
                        page_count: output.page_count,
                        focus_page,
                    }));
                }
                Ok(Err(error)) => {
                    let _ = update_tx.send(PdfUpdate::Typeset(TypesetUpdate::FocusFailed {
                        request_id,
                        focus,
                        message: error.to_string(),
                    }));
                }
                Err(error) => {
                    let _ = update_tx.send(PdfUpdate::Typeset(TypesetUpdate::FocusFailed {
                        request_id,
                        focus,
                        message: format!("Focused proof task panicked: {error}"),
                    }));
                }
            }
        }
    }
}

pub async fn handle_generate_preview(
    input: TypesetInput,
    config: TypesetConfig,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    match tokio::task::spawn_blocking(move || pdf_typeset::typeset(&input, &config)).await {
        Ok(Ok(pdf_bytes)) => {
            let page_count = count_pdf_pages(&pdf_bytes);
            let _ = update_tx.send(PdfUpdate::TypesetPreviewGenerated {
                pdf_bytes,
                page_count,
            });
        }
        Ok(Err(e)) => send_error(update_tx, format!("Typesetting failed: {e}")),
        Err(e) => send_error(update_tx, format!("Typesetting task panicked: {e}")),
    }
}

pub async fn handle_generate(
    input: TypesetInput,
    config: TypesetConfig,
    output_path: PathBuf,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    match tokio::task::spawn_blocking(move || pdf_typeset::typeset(&input, &config)).await {
        Ok(Ok(pdf_bytes)) => match tokio::fs::write(&output_path, &pdf_bytes).await {
            Ok(()) => {
                let _ = update_tx.send(PdfUpdate::TypesetComplete { path: output_path });
            }
            Err(e) => send_error(update_tx, format!("Failed to write PDF: {e}")),
        },
        Ok(Err(e)) => send_error(update_tx, format!("Typesetting failed: {e}")),
        Err(e) => send_error(update_tx, format!("Typesetting task panicked: {e}")),
    }
}

/// Acquire a document, convert it once (capturing its fetched assets), and
/// compile a preview. Returns both the raw payload to persist and the converted
/// artifact to cache in-memory for cheap recompiles.
pub async fn handle_import(
    source: String,
    mut config: TypesetConfig,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    let task = tokio::task::spawn_blocking(move || -> Result<_, String> {
        let imported = pdf_import::fetch(&source).map_err(|e| format!("Import failed: {e}"))?;
        // Capture the assets the importer fetches so they can be cached offline.
        let cap = pdf_typeset::CapturingResolver::new(&imported);
        let conversion = pdf_typeset::ConversionOptions::from_config(&config);
        let doc = convert(imported.kind, &imported.payload, &cap, &conversion);
        let raw_assets = cap.into_assets();
        // The import emits content only; the extracted title seeds the template's
        // title page unless the user already chose one. The UI mirrors this same
        // defaulting when it receives `TypesetImported`, so later recompiles match.
        if config.doc_title.trim().is_empty()
            && let Some(title) = &doc.title
        {
            config.doc_title.clone_from(title);
        }
        let pdf = pdf_typeset::compile_prepared(&doc, &config)
            .map_err(|e| format!("Typesetting failed: {e}"))?;
        // Read after conversion — figure upgrades are counted as they resolve.
        let asset_report = imported.asset_report();
        Ok((
            source,
            imported.kind,
            imported.payload,
            raw_assets,
            doc,
            conversion,
            pdf,
            asset_report,
        ))
    });
    match task.await {
        Ok(Ok((source, kind, payload, raw_assets, doc, conversion, pdf_bytes, asset_report))) => {
            let page_count = count_pdf_pages(&pdf_bytes);
            let _ = update_tx.send(PdfUpdate::TypesetImported {
                pdf_bytes,
                page_count,
                source,
                payload: Arc::new(payload),
                kind,
                raw_assets: Arc::new(raw_assets),
                body: Arc::new(doc.body),
                assets: Arc::new(doc.assets),
                outline: Arc::new(doc.outline),
                title: doc.title,
                stats: doc.stats,
                conversion,
                asset_report,
            });
        }
        Ok(Err(msg)) => send_error(update_tx, msg),
        Err(e) => send_error(update_tx, format!("Import task panicked: {e}")),
    }
}

/// Re-convert a cached import from its raw HTML + assets (offline) and compile a
/// preview — the restore path, which also refreshes the in-memory converted cache.
/// The session's saved section `overrides` are applied to the compile.
pub async fn handle_reconvert(
    payload: Arc<String>,
    kind: InputFormat,
    raw_assets: SharedAssets,
    overrides: SectionOverrides,
    config: TypesetConfig,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    let task = tokio::task::spawn_blocking(move || -> Result<_, String> {
        let resolver = pdf_typeset::MapResolver::new(raw_assets.iter().cloned());
        let conversion = pdf_typeset::ConversionOptions::from_config(&config);
        let doc = convert(kind, &payload, &resolver, &conversion);
        let assembled = pdf_typeset::assemble_body(&doc.body, &doc.outline, &overrides);
        let pdf = pdf_typeset::compile_body(&assembled, &doc.assets, &config)
            .map_err(|e| format!("Typesetting failed: {e}"))?;
        Ok((doc, conversion, pdf))
    });
    match task.await {
        Ok(Ok((doc, conversion, pdf_bytes))) => {
            let page_count = count_pdf_pages(&pdf_bytes);
            let _ = update_tx.send(PdfUpdate::TypesetReconverted {
                pdf_bytes,
                page_count,
                body: Arc::new(doc.body),
                assets: Arc::new(doc.assets),
                outline: Arc::new(doc.outline),
                title: doc.title,
                stats: doc.stats,
                conversion,
            });
        }
        Ok(Err(msg)) => send_error(update_tx, msg),
        Err(e) => send_error(update_tx, format!("Reconvert task panicked: {e}")),
    }
}

/// Recompile an already-converted import (cached `body` + `assets`) to a preview.
/// The cheap path taken on settings changes — no network, no re-conversion, and
/// the `Arc`s avoid copying asset bytes. Section `overrides` are applied as a
/// string pass over the cached body.
pub async fn handle_compile_imported(
    body: Arc<String>,
    assets: SharedAssets,
    outline: SharedOutline,
    overrides: SectionOverrides,
    config: TypesetConfig,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    let task = tokio::task::spawn_blocking(move || {
        let assembled = pdf_typeset::assemble_body(&body, &outline, &overrides);
        pdf_typeset::compile_body(&assembled, &assets, &config)
    });
    match task.await {
        Ok(Ok(pdf_bytes)) => {
            let page_count = count_pdf_pages(&pdf_bytes);
            let _ = update_tx.send(PdfUpdate::TypesetPreviewGenerated {
                pdf_bytes,
                page_count,
            });
        }
        Ok(Err(e)) => send_error(update_tx, format!("Typesetting failed: {e}")),
        Err(e) => send_error(update_tx, format!("Typesetting task panicked: {e}")),
    }
}

/// Write a freshly typeset PDF to a unique temp file and signal the imposition
/// mode to pick it up. The imposition pipeline is path-based, so a temp file is
/// the cleanest handoff.
async fn send_pdf_to_impose(pdf_bytes: Vec<u8>, update_tx: &pdf_async_runtime::UpdateSender) {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let path = std::env::temp_dir().join(format!("print-junk-typeset-{unique}.pdf"));
    match tokio::fs::write(&path, &pdf_bytes).await {
        Ok(()) => {
            let _ = update_tx.send(PdfUpdate::TypesetReadyForImpose { path });
        }
        Err(e) => send_error(update_tx, format!("Failed to write PDF: {e}")),
    }
}

pub async fn handle_send_to_impose(
    input: TypesetInput,
    config: TypesetConfig,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    match tokio::task::spawn_blocking(move || pdf_typeset::typeset(&input, &config)).await {
        Ok(Ok(pdf_bytes)) => send_pdf_to_impose(pdf_bytes, update_tx).await,
        Ok(Err(e)) => send_error(update_tx, format!("Typesetting failed: {e}")),
        Err(e) => send_error(update_tx, format!("Typesetting task panicked: {e}")),
    }
}

/// Compile a converted import (cached `body` + `assets`) and write it to `output_path`.
pub async fn handle_generate_imported(
    body: Arc<String>,
    assets: SharedAssets,
    outline: SharedOutline,
    overrides: SectionOverrides,
    config: TypesetConfig,
    output_path: PathBuf,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    let task = tokio::task::spawn_blocking(move || {
        let assembled = pdf_typeset::assemble_body(&body, &outline, &overrides);
        pdf_typeset::compile_body(&assembled, &assets, &config)
    });
    match task.await {
        Ok(Ok(pdf_bytes)) => match tokio::fs::write(&output_path, &pdf_bytes).await {
            Ok(()) => {
                let _ = update_tx.send(PdfUpdate::TypesetComplete { path: output_path });
            }
            Err(e) => send_error(update_tx, format!("Failed to write PDF: {e}")),
        },
        Ok(Err(e)) => send_error(update_tx, format!("Typesetting failed: {e}")),
        Err(e) => send_error(update_tx, format!("Typesetting task panicked: {e}")),
    }
}

/// Compile a converted import and hand the result to the imposition mode.
pub async fn handle_send_imported_to_impose(
    body: Arc<String>,
    assets: SharedAssets,
    outline: SharedOutline,
    overrides: SectionOverrides,
    config: TypesetConfig,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    let task = tokio::task::spawn_blocking(move || {
        let assembled = pdf_typeset::assemble_body(&body, &outline, &overrides);
        pdf_typeset::compile_body(&assembled, &assets, &config)
    });
    match task.await {
        Ok(Ok(pdf_bytes)) => send_pdf_to_impose(pdf_bytes, update_tx).await,
        Ok(Err(e)) => send_error(update_tx, format!("Typesetting failed: {e}")),
        Err(e) => send_error(update_tx, format!("Typesetting task panicked: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    /// End-to-end import handler check: acquire a local document, convert it
    /// (capturing its fetched image), compile, and emit a `TypesetImported`
    /// update carrying the raw payload + converted artifact + stats.
    #[tokio::test]
    async fn import_handler_fetches_converts_and_compiles() {
        const HTML: &str = r##"<html><body><article class="ltx_document">
            <h1 class="ltx_title ltx_title_document">Test</h1>
            <p class="ltx_p">See<cite class="ltx_cite"><a href="#bib.bib1">1</a></cite> and
              <math><semantics><annotation encoding="application/x-tex">a+b</annotation></semantics></math>.
              <img src="fig.png"></p>
            <ol class="ltx_biblist"><li id="bib.bib1" class="ltx_bibitem">
              <span class="ltx_tag">[1]</span><span class="ltx_bibblock">A. Author. Title. 2020.</span>
            </li></ol></article></body></html>"##;
        // A valid 1×1 PNG so Typst can embed the figure during compilation.
        let png = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DAAAAEAQEARwbK3gAAAABJRU5ErkJggg==")
            .unwrap();

        let dir = std::env::temp_dir().join(format!("pj-import-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("doc.html"), HTML).unwrap();
        std::fs::write(dir.join("fig.png"), &png).unwrap();
        let source = dir.join("doc.html").to_string_lossy().into_owned();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let tx = pdf_async_runtime::UpdateSender::new(
            pdf_async_runtime::JobContext {
                session: pdf_async_runtime::SessionId(1),
                request: pdf_async_runtime::RequestId(1),
                revision: pdf_async_runtime::RevisionId(1),
                destination: pdf_async_runtime::DestinationId::Typesetting,
                lane: pdf_async_runtime::RequestLane::Import,
            },
            tx,
        );
        handle_import(source, TypesetConfig::default(), &tx).await;
        let update = rx.try_recv().expect("an update was sent").update;
        std::fs::remove_dir_all(&dir).ok();

        match update {
            PdfUpdate::TypesetImported {
                pdf_bytes,
                page_count,
                raw_assets,
                body,
                stats,
                ..
            } => {
                assert!(!pdf_bytes.is_empty() && page_count >= 1, "valid PDF");
                assert_eq!(stats.citations, 1, "one citation linked");
                assert!(stats.math_native >= 1, "native math converted");
                assert!(
                    raw_assets.iter().any(|(n, _)| n == "fig.png"),
                    "the fetched image was captured for caching"
                );
                assert!(
                    body.contains("#link(<bib-bib1>)"),
                    "citation links to the bib label: {body}"
                );
            }
            other => panic!("expected TypesetImported, got {other:?}"),
        }
    }
}
