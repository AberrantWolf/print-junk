use crate::views::ViewerState;
use pdf_async_runtime::{PdfCommand, PdfUpdate};

#[cfg(not(target_arch = "wasm32"))]
use super::Mode;
use super::{PrintJunkApp, ProgressState};

impl PrintJunkApp {
    pub(super) fn drain_worker_updates(&mut self) -> bool {
        let mut had_worker_updates = false;
        self.progress
            .retain(|context, _| self.command_tx.accepts(*context));
        while let Ok(envelope) = self.update_rx.try_recv() {
            had_worker_updates = true;
            let context = envelope.context;
            let update = envelope.update;
            if !self.command_tx.accepts(context) {
                if let PdfUpdate::ViewerLoaded { doc_id, .. } = update {
                    let _ = self.command_tx.send(PdfCommand::ViewerClose { doc_id });
                }
                continue;
            }
            match update {
                PdfUpdate::JobFinished => {
                    self.progress.remove(&context);
                    match (context.destination, context.lane) {
                        (
                            pdf_async_runtime::DestinationId::Imposition,
                            pdf_async_runtime::RequestLane::Preview,
                        ) => self.impose_state.preview_generation = None,
                        #[cfg(not(target_arch = "wasm32"))]
                        (
                            pdf_async_runtime::DestinationId::Typesetting,
                            pdf_async_runtime::RequestLane::Preview,
                        ) => self.typesetting_state.preview_rendering = false,
                        #[cfg(not(target_arch = "wasm32"))]
                        (
                            pdf_async_runtime::DestinationId::Typesetting,
                            pdf_async_runtime::RequestLane::Import,
                        ) => self.typesetting_state.importing = false,
                        _ => {}
                    }
                }
                PdfUpdate::Progress {
                    operation,
                    current,
                    total,
                } => {
                    self.progress.insert(
                        context,
                        ProgressState {
                            operation,
                            current,
                            total,
                        },
                    );
                }
                PdfUpdate::FlashcardsTableLoaded { table, warnings } => {
                    log::info!(
                        "Loaded {} row(s), {} column(s) from CSV",
                        table.rows.len(),
                        table.columns.len()
                    );
                    self.flashcard_state.set_table(table, warnings);
                }
                PdfUpdate::FlashcardsComplete { path, card_count } => {
                    log::info!("Generated {} flashcards → {}", card_count, path.display());

                    // Load preview if it's a temp file
                    if path.starts_with(std::env::temp_dir()) {
                        let _ = self
                            .command_tx
                            .followup(context, PdfCommand::ViewerLoad { path });
                    }
                }
                PdfUpdate::FlashcardsConfigLoaded { options, cards } => {
                    self.flashcard_state.apply_options(&options);
                    if let Some(cards) = cards {
                        log::info!("Loaded deck with {} cards", cards.len());
                        self.flashcard_state.cards = cards;
                        // A deck supplies finished cards — no source table to map.
                        self.flashcard_state.csv_table = None;
                        self.flashcard_state.csv_path.clear();
                        self.flashcard_state.paste_text.clear();
                        self.flashcard_state.load_warnings.clear();
                    } else {
                        log::info!("Applied layout template");
                    }
                    self.flashcard_state.needs_regeneration = true;
                }
                PdfUpdate::ImposeLoaded { doc_id, page_count } => {
                    log::info!("Loaded PDF with {page_count} pages (ID: {doc_id:?})");
                }
                PdfUpdate::ImposeComplete { path } => {
                    log::info!("Imposed PDF → {}", path.display());
                }
                PdfUpdate::ImposePreviewGenerated {
                    pdf_bytes,
                    page_count,
                    revision,
                } => {
                    log::info!("Preview generated with {page_count} printer pages");
                    if revision == self.impose_state.preview_revision {
                        self.impose_state.needs_regeneration = false;
                        // Load the preview bytes into the viewer (no disk round-trip)
                        if !pdf_bytes.is_empty() {
                            let _ = self.command_tx.followup(
                                context,
                                PdfCommand::ViewerLoadBytes {
                                    pdf_bytes,
                                    install_policy: pdf_async_runtime::ViewerInstallPolicy::PreserveLogicalLocation,
                                },
                            );
                        }
                    } else {
                        log::info!("Discarding preview for superseded imposition settings");
                    }
                }
                PdfUpdate::ImposePreviewFinished { revision } => {
                    if self.impose_state.preview_generation == Some(revision) {
                        self.impose_state.preview_generation = None;
                    }
                }
                PdfUpdate::ImposeConfigLoaded { options } => {
                    log::info!("Configuration loaded");
                    self.impose_state.options = options.clone();
                    self.impose_state.invalidate_preview();

                    // Recalculate stats with new options
                    let _ = self.command_tx.send(PdfCommand::ImposeCalculateStats {
                        options,
                        revision: self.impose_state.preview_revision,
                    });
                }
                PdfUpdate::ImposePlanAnalyzed { plan } => {
                    if !matches!(
                        context.lane,
                        pdf_async_runtime::RequestLane::Preview
                            | pdf_async_runtime::RequestLane::Analysis
                    ) || context.revision.0 != self.impose_state.preview_revision
                    {
                        continue;
                    }
                    self.impose_state.preflight_issues.clone_from(&plan.issues);
                    self.impose_state.plan = Some(*plan);
                }
                PdfUpdate::CalibrationComplete {
                    path,
                    is_verification,
                } => {
                    let kind = if is_verification {
                        "verification"
                    } else {
                        "calibration"
                    };
                    log::info!("Generated duplex {kind} sheet → {}", path.display());
                }
                #[cfg(not(target_arch = "wasm32"))]
                PdfUpdate::TypesetEditableLoaded { path, text } => {
                    if self.typesetting_state.source_path.as_ref() == Some(&path) {
                        if self.typesetting_state.source_text.is_empty() {
                            self.typesetting_state.source_text = text;
                            self.typesetting_state.needs_regeneration = true;
                        } else {
                            self.operation_error = Some("Editable text changed while its source was loading. Your edits were retained.".into());
                        }
                    }
                }
                #[cfg(not(target_arch = "wasm32"))]
                PdfUpdate::TypesetPreviewGenerated {
                    pdf_bytes,
                    page_count,
                } => {
                    self.typesetting_state.preview_page_count = page_count;
                    let install_policy = std::mem::replace(
                        &mut self.typesetting_state.preview_install_policy,
                        pdf_async_runtime::ViewerInstallPolicy::PreserveLogicalLocation,
                    );
                    // Reuse the shared viewer pipeline (preserves scroll/page/zoom).
                    let _ = self.command_tx.followup(
                        context,
                        PdfCommand::ViewerLoadBytes {
                            pdf_bytes,
                            install_policy,
                        },
                    );
                }
                #[cfg(not(target_arch = "wasm32"))]
                PdfUpdate::TypesetImported {
                    pdf_bytes,
                    page_count,
                    source,
                    payload,
                    kind,
                    raw_assets,
                    body,
                    assets,
                    outline,
                    title,
                    stats,
                    conversion,
                    asset_report,
                } => {
                    self.typesetting_state.importing = false;
                    self.typesetting_state.import_error = None;
                    self.typesetting_state.preview_page_count = page_count;
                    // Mirror the worker's title defaulting (the preview was compiled
                    // with it), so the Document section shows the effective title and
                    // later recompiles agree with what's on screen.
                    if self.typesetting_state.config.doc_title.trim().is_empty()
                        && let Some(t) = &title
                    {
                        self.typesetting_state.config.doc_title.clone_from(t);
                    }
                    // Cache the raw payload (persisted) plus the converted artifact
                    // (in-memory) for cheap recompiles on settings changes.
                    // Re-importing the same source (the assets-retry path) keeps
                    // its section overrides — the stable ids still match.
                    let overrides = self
                        .typesetting_state
                        .import
                        .take()
                        .filter(|s| s.source == source)
                        .map_or_default(|s| s.overrides);
                    self.typesetting_state.import = Some(crate::views::ImportSession {
                        source,
                        payload,
                        kind,
                        raw_assets,
                        overrides,
                        asset_report: Some(asset_report),
                        converted: Some(crate::views::ConvertedImport {
                            body,
                            assets,
                            outline,
                            title,
                            stats,
                            conversion,
                        }),
                        reconvert_requested: true,
                    });
                    let install_policy = std::mem::replace(
                        &mut self.typesetting_state.preview_install_policy,
                        pdf_async_runtime::ViewerInstallPolicy::PreserveLogicalLocation,
                    );
                    let _ = self.command_tx.followup(
                        context,
                        PdfCommand::ViewerLoadBytes {
                            pdf_bytes,
                            install_policy,
                        },
                    );
                }
                #[cfg(not(target_arch = "wasm32"))]
                PdfUpdate::TypesetReconverted {
                    pdf_bytes,
                    page_count,
                    body,
                    assets,
                    outline,
                    title,
                    stats,
                    conversion,
                } => {
                    self.typesetting_state.preview_page_count = page_count;
                    if let Some(import) = self.typesetting_state.import.as_mut() {
                        import.converted = Some(crate::views::ConvertedImport {
                            body,
                            assets,
                            outline,
                            title,
                            stats,
                            conversion,
                        });
                    }
                    let install_policy = std::mem::replace(
                        &mut self.typesetting_state.preview_install_policy,
                        pdf_async_runtime::ViewerInstallPolicy::PreserveLogicalLocation,
                    );
                    let _ = self.command_tx.followup(
                        context,
                        PdfCommand::ViewerLoadBytes {
                            pdf_bytes,
                            install_policy,
                        },
                    );
                }
                #[cfg(not(target_arch = "wasm32"))]
                PdfUpdate::TypesetComplete { path } => {
                    log::info!("Typeset PDF → {}", path.display());
                }
                #[cfg(not(target_arch = "wasm32"))]
                PdfUpdate::TypesetReadyForImpose { path } => {
                    log::info!("Sending typeset PDF to Impose: {}", path.display());
                    if !self.impose_state.options.input_files.contains(&path) {
                        self.impose_state.options.input_files.push(path);
                        self.impose_state.invalidate_preview();
                    }
                    self.mode = Mode::Impose;
                }
                PdfUpdate::Error { message } => {
                    log::error!("Error: {message}");
                    self.operation_error = Some(message.clone());
                    // Surface an error during an import attempt next to the field.
                    #[cfg(not(target_arch = "wasm32"))]
                    if context.destination == pdf_async_runtime::DestinationId::Typesetting
                        && context.lane == pdf_async_runtime::RequestLane::Import
                    {
                        self.typesetting_state.import_error = Some(message.clone());
                    }
                }
                PdfUpdate::ViewerLoaded {
                    doc_id,
                    metadata,
                    install_policy,
                } => {
                    use pdf_async_runtime::DestinationId;
                    if !self.command_tx.accepts_viewer(context) {
                        let _ = self.command_tx.send(PdfCommand::ViewerClose { doc_id });
                        continue;
                    }
                    let is_standalone_viewer = context.destination == DestinationId::Viewer;
                    let command_tx = self.command_tx.clone();
                    let viewer_ref = match context.destination {
                        DestinationId::Flashcards => &mut self.flashcard_state.preview_viewer,
                        DestinationId::Imposition => &mut self.impose_state.preview_viewer,
                        #[cfg(not(target_arch = "wasm32"))]
                        DestinationId::Typesetting => &mut self.typesetting_state.preview_viewer,
                        // Typesetting can't run on wasm, so it never loads a preview;
                        // map to the standalone viewer to keep the match exhaustive.
                        _ => &mut self.viewer_state,
                    };
                    let page_count = metadata.page_count;
                    for warning in &metadata.warnings {
                        log::warn!("PDF navigation metadata: {warning}");
                    }
                    let superseded_pending = if let Some(existing) = viewer_ref {
                        existing.begin_document(
                            doc_id,
                            metadata,
                            match install_policy {
                                pdf_async_runtime::ViewerInstallPolicy::ResetToStart => {
                                    crate::views::viewer::ViewerLoadPolicy::ResetToStart
                                }
                                pdf_async_runtime::ViewerInstallPolicy::PreserveLogicalLocation => {
                                    crate::views::viewer::ViewerLoadPolicy::PreserveLogicalLocation
                                }
                            },
                        )
                    } else {
                        *viewer_ref = Some(ViewerState::new(
                            doc_id,
                            metadata,
                            is_standalone_viewer,
                            command_tx,
                        ));
                        None
                    };
                    if let Some(old_id) = superseded_pending {
                        let _ = self
                            .command_tx
                            .send(PdfCommand::ViewerClose { doc_id: old_id });
                    }
                    log::info!("Loaded PDF with {page_count} pages");
                }
                PdfUpdate::ViewerPageRendered {
                    doc_id,
                    page_index,
                    image,
                    render_scale,
                    page_width_pts,
                    page_height_pts,
                } => {
                    let size_pts = (page_width_pts, page_height_pts);
                    let Some(viewer) = self.viewer_for_document_mut(doc_id) else {
                        continue;
                    };
                    let total_pages = viewer.total_pages_for(doc_id).unwrap_or(0);
                    let old_doc_id = viewer.set_rendered_page(doc_id, page_index, image, size_pts);
                    if let Some(old_doc_id) = old_doc_id {
                        let _ = self
                            .command_tx
                            .send(PdfCommand::ViewerClose { doc_id: old_doc_id });
                    }

                    let mut prefetch_pages = Vec::new();
                    if page_index > 0 {
                        prefetch_pages.push(page_index - 1);
                    }
                    if page_index + 1 < total_pages {
                        prefetch_pages.push(page_index + 1);
                    }
                    // Also prefetch 2 pages ahead for smoother forward navigation
                    if page_index + 2 < total_pages {
                        prefetch_pages.push(page_index + 2);
                    }

                    if !prefetch_pages.is_empty() {
                        let _ = self.command_tx.send(PdfCommand::ViewerPrefetchPages {
                            doc_id,
                            page_indices: prefetch_pages,
                            render_scale,
                        });
                    }
                }
                PdfUpdate::ViewerClosed { doc_id } => {
                    // Only clear if the closed doc_id matches the current one
                    // (stale close events arrive when old documents are replaced)
                    if let Some(state) = &self.viewer_state
                        && state.current_doc_id() == doc_id
                    {
                        self.viewer_state = None;
                        log::info!("Closed PDF");
                    }
                    for preview in self.preview_viewers_mut() {
                        if preview
                            .as_ref()
                            .is_some_and(|s| s.current_doc_id() == doc_id)
                        {
                            *preview = None;
                        }
                    }
                }
                PdfUpdate::ViewerFailed {
                    doc_id,
                    operation,
                    message,
                } => {
                    if let Some(doc_id) = doc_id {
                        let discarded_pending = self
                            .viewer_for_document_mut(doc_id)
                            .is_some_and(|viewer| viewer.fail_document(doc_id));
                        if discarded_pending {
                            let _ = self.command_tx.send(PdfCommand::ViewerClose { doc_id });
                        }
                    }
                    log::error!("PDF viewer {operation} failed: {message}");
                    self.operation_error = Some(message);
                }
            }
        }
        had_worker_updates
    }
}
