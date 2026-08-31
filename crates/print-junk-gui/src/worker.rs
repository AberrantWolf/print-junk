use pdf_async_runtime::{PdfCommand, PdfUpdate};
use tokio::sync::mpsc;

use crate::handlers;
#[cfg(feature = "pdf-viewer")]
use crate::viewer;

/// Async worker task that processes PDF commands and sends updates
pub async fn worker_task(
    mut command_rx: mpsc::UnboundedReceiver<pdf_async_runtime::CommandEnvelope>,
    update_tx: mpsc::UnboundedSender<pdf_async_runtime::UpdateEnvelope>,
) {
    #[cfg(feature = "pdf-viewer")]
    let mut viewer_state = Some(viewer::ViewerState::new());

    let mut impose_doc_store = handlers::impose::ImposeDocStore::new();
    #[cfg(not(target_arch = "wasm32"))]
    let typeset_gate = std::sync::Arc::new(tokio::sync::Semaphore::new(2));

    while let Some(job) = command_rx.recv().await {
        if !job.should_execute() {
            continue;
        }
        let updates = pdf_async_runtime::UpdateSender::for_job(&job, update_tx.clone());
        process_command(
            job.command,
            &mut impose_doc_store,
            #[cfg(feature = "pdf-viewer")]
            &mut viewer_state,
            &updates,
            #[cfg(not(target_arch = "wasm32"))]
            &typeset_gate,
        )
        .await;
    }
}

async fn process_command(
    cmd: PdfCommand,
    impose_doc_store: &mut handlers::impose::ImposeDocStore,
    #[cfg(feature = "pdf-viewer")] viewer_state: &mut Option<viewer::ViewerState>,
    update_tx: &pdf_async_runtime::UpdateSender,
    #[cfg(not(target_arch = "wasm32"))] typeset_gate: &std::sync::Arc<tokio::sync::Semaphore>,
) {
    match cmd {
        #[cfg(not(target_arch = "wasm32"))]
        PdfCommand::Typeset(command) => {
            let updates = update_tx.clone();
            let gate = typeset_gate.clone();
            tokio::spawn(async move {
                let Ok(_permit) = gate.acquire_owned().await else {
                    return;
                };
                if updates.should_execute() {
                    handlers::typesetting::handle_publication(command, &updates).await;
                }
                let _ = updates.send(PdfUpdate::JobFinished);
            });
            return;
        }
        PdfCommand::FlashcardsLoadCsv {
            input_path,
            has_headers,
        } => {
            handlers::flashcards::handle_load_csv(input_path, has_headers, update_tx).await;
        }
        PdfCommand::FlashcardsLoadText { text, has_headers } => {
            handlers::flashcards::handle_load_text(&text, has_headers, update_tx);
        }
        PdfCommand::FlashcardsGenerate {
            cards,
            options,
            output_path,
        } => {
            handlers::flashcards::handle_generate(cards, options, output_path, update_tx).await;
        }
        PdfCommand::FlashcardsLoadConfig { path } => {
            handlers::flashcards::handle_load_config(path, update_tx).await;
        }
        PdfCommand::ImposeLoad { input_path } => {
            handlers::impose::handle_load(input_path, update_tx).await;
        }
        PdfCommand::ImposeGeneratePreview { options, revision } => {
            // Process the most recent preview
            handlers::impose::handle_generate_preview(
                options,
                revision,
                impose_doc_store,
                update_tx,
            )
            .await;
        }
        PdfCommand::ImposeGenerate {
            options,
            output_path,
            preview_sources,
        } => {
            handlers::impose::handle_generate(options, output_path, preview_sources, update_tx)
                .await;
        }
        PdfCommand::ImposeLoadConfig { path } => {
            handlers::impose::handle_load_config(path, update_tx).await;
        }
        PdfCommand::ImposeCalculateStats { options, .. } => {
            handlers::impose::handle_calculate_stats(options, update_tx).await;
        }
        #[cfg(feature = "pdf-viewer")]
        PdfCommand::ViewerLoad { path } => {
            if let Some(state) = viewer_state {
                handlers::viewer::handle_load(path, state, update_tx).await;
            } else {
                let _ = update_tx.send(PdfUpdate::Error {
                    message: "PDF viewer not initialized".to_string(),
                });
            }
        }
        #[cfg(feature = "pdf-viewer")]
        PdfCommand::ViewerLoadBytes {
            pdf_bytes,
            page_count,
        } => {
            if let Some(state) = viewer_state {
                handlers::viewer::handle_load_bytes(pdf_bytes, page_count, state, update_tx);
            } else {
                let _ = update_tx.send(PdfUpdate::Error {
                    message: "PDF viewer not initialized".to_string(),
                });
            }
        }
        #[cfg(feature = "pdf-viewer")]
        PdfCommand::ViewerRenderPage {
            doc_id,
            page_index,
            zoom_level,
        } => {
            if let Some(state) = viewer_state {
                handlers::viewer::handle_render_page(
                    doc_id, page_index, zoom_level, state, update_tx,
                )
                .await;
            } else {
                let _ = update_tx.send(PdfUpdate::Error {
                    message: "PDF viewer not initialized".to_string(),
                });
            }
        }
        #[cfg(feature = "pdf-viewer")]
        PdfCommand::ViewerPrefetchPages {
            doc_id,
            page_indices,
            zoom_level,
        } => {
            if let Some(state) = viewer_state {
                handlers::viewer::handle_prefetch_pages(doc_id, page_indices, zoom_level, state)
                    .await;
            }
        }
        #[cfg(feature = "pdf-viewer")]
        PdfCommand::ViewerClose { doc_id } => {
            if let Some(state) = viewer_state {
                handlers::viewer::handle_close(doc_id, state, update_tx);
            }
        }
        #[cfg(not(feature = "pdf-viewer"))]
        PdfCommand::ViewerLoad { .. }
        | PdfCommand::ViewerLoadBytes { .. }
        | PdfCommand::ViewerRenderPage { .. }
        | PdfCommand::ViewerPrefetchPages { .. }
        | PdfCommand::ViewerClose { .. } => {
            handlers::viewer::handle_viewer_unavailable(update_tx);
        }
        #[cfg(not(target_arch = "wasm32"))]
        PdfCommand::TypesetLoadEditable { path } => {
            handlers::typesetting::handle_load_editable(path, update_tx).await;
        }
        #[cfg(not(target_arch = "wasm32"))]
        PdfCommand::TypesetGeneratePreview { input, config } => {
            // Typst compilation is slow; keep only the most recent preview request.
            handlers::typesetting::handle_generate_preview(input, config, update_tx).await;
        }
        #[cfg(not(target_arch = "wasm32"))]
        PdfCommand::TypesetGenerate {
            input,
            config,
            output_path,
        } => {
            handlers::typesetting::handle_generate(input, config, output_path, update_tx).await;
        }
        #[cfg(not(target_arch = "wasm32"))]
        PdfCommand::TypesetSendToImpose { input, config } => {
            handlers::typesetting::handle_send_to_impose(input, config, update_tx).await;
        }
        #[cfg(not(target_arch = "wasm32"))]
        PdfCommand::TypesetImport { source, config } => {
            handlers::typesetting::handle_import(source, config, update_tx).await;
        }
        #[cfg(not(target_arch = "wasm32"))]
        PdfCommand::TypesetReconvert {
            payload,
            kind,
            raw_assets,
            overrides,
            config,
        } => {
            handlers::typesetting::handle_reconvert(
                payload, kind, raw_assets, overrides, config, update_tx,
            )
            .await;
        }
        #[cfg(not(target_arch = "wasm32"))]
        PdfCommand::TypesetCompileImported {
            body,
            assets,
            outline,
            overrides,
            config,
        } => {
            // Like the text-preview path, settings changes can fire every frame;
            // keep only the most recent recompile request.
            handlers::typesetting::handle_compile_imported(
                body, assets, outline, overrides, config, update_tx,
            )
            .await;
        }
        #[cfg(not(target_arch = "wasm32"))]
        PdfCommand::TypesetGenerateImported {
            body,
            assets,
            outline,
            overrides,
            config,
            output_path,
        } => {
            handlers::typesetting::handle_generate_imported(
                body,
                assets,
                outline,
                overrides,
                config,
                output_path,
                update_tx,
            )
            .await;
        }
        #[cfg(not(target_arch = "wasm32"))]
        PdfCommand::TypesetSendImportedToImpose {
            body,
            assets,
            outline,
            overrides,
            config,
        } => {
            handlers::typesetting::handle_send_imported_to_impose(
                body, assets, outline, overrides, config, update_tx,
            )
            .await;
        }
    }
    let _ = update_tx.send(PdfUpdate::JobFinished);
}
