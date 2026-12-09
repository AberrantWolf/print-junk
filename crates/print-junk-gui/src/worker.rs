use pdf_async_runtime::{PdfCommand, PdfUpdate};
use std::sync::Arc;
use tokio::sync::{Mutex, Semaphore, mpsc};

use crate::handlers;
#[cfg(feature = "pdf-viewer")]
use crate::viewer;

/// Async worker task that processes PDF commands and sends updates
pub async fn worker_task(
    mut command_rx: mpsc::UnboundedReceiver<pdf_async_runtime::CommandEnvelope>,
    update_tx: mpsc::UnboundedSender<pdf_async_runtime::UpdateEnvelope>,
) {
    #[cfg(feature = "pdf-viewer")]
    let viewer_state = Arc::new(Mutex::new(viewer::ViewerState::new()));

    let impose_doc_store = Arc::new(Mutex::new(handlers::impose::ImposeDocStore::new()));
    let typeset_gate = Arc::new(Semaphore::new(1));
    let render_workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .saturating_sub(1)
        .clamp(1, 4);
    let render_gate = Arc::new(Semaphore::new(render_workers));

    while let Some(job) = command_rx.recv().await {
        if !job.should_execute() {
            continue;
        }

        let impose_doc_store = impose_doc_store.clone();
        let typeset_gate = typeset_gate.clone();
        let render_gate = render_gate.clone();
        let update_tx = update_tx.clone();
        #[cfg(feature = "pdf-viewer")]
        let viewer_state = viewer_state.clone();

        #[cfg(not(target_arch = "wasm32"))]
        tokio::spawn(async move {
            execute_job(
                job,
                impose_doc_store,
                #[cfg(feature = "pdf-viewer")]
                viewer_state,
                typeset_gate,
                render_gate,
                update_tx,
            )
            .await;
        });

        #[cfg(target_arch = "wasm32")]
        execute_job(
            job,
            impose_doc_store,
            #[cfg(feature = "pdf-viewer")]
            viewer_state,
            typeset_gate,
            render_gate,
            update_tx,
        )
        .await;
    }
}

async fn execute_job(
    job: pdf_async_runtime::CommandEnvelope,
    impose_doc_store: Arc<Mutex<handlers::impose::ImposeDocStore>>,
    #[cfg(feature = "pdf-viewer")] viewer_state: Arc<Mutex<viewer::ViewerState>>,
    typeset_gate: Arc<Semaphore>,
    render_gate: Arc<Semaphore>,
    update_tx: mpsc::UnboundedSender<pdf_async_runtime::UpdateEnvelope>,
) {
    let updates = pdf_async_runtime::UpdateSender::for_job(&job, update_tx);
    let context = job.context;

    // Typst work is deliberately single-flight. The semaphore is fair, exports
    // retain FIFO order, and a replaceable preview rechecks ownership after it
    // reaches the front so queued obsolete requests are discarded cheaply.
    let _typeset_permit = if context.destination == pdf_async_runtime::DestinationId::Typesetting {
        Some(
            typeset_gate
                .acquire_owned()
                .await
                .expect("typesetting semaphore closed"),
        )
    } else {
        None
    };
    if !updates.should_execute() {
        return;
    }

    // Foreground page renders wait for bounded capacity. Prefetch is best-effort:
    // it never queues behind visible work and is simply dropped under load.
    let _render_permit = match context.lane {
        pdf_async_runtime::RequestLane::ViewerRender => Some(
            render_gate
                .acquire_owned()
                .await
                .expect("viewer render semaphore closed"),
        ),
        pdf_async_runtime::RequestLane::Prefetch => {
            if let Ok(permit) = render_gate.try_acquire_owned() {
                Some(permit)
            } else {
                let _ = updates.send_if_current(PdfUpdate::JobFinished);
                return;
            }
        }
        _ => None,
    };
    if !updates.should_execute() {
        return;
    }

    process_command(
        job.command,
        &impose_doc_store,
        #[cfg(feature = "pdf-viewer")]
        &viewer_state,
        &updates,
    )
    .await;
    let _ = updates.send_if_current(PdfUpdate::JobFinished);
}

async fn process_command(
    cmd: PdfCommand,
    impose_doc_store: &Arc<Mutex<handlers::impose::ImposeDocStore>>,
    #[cfg(feature = "pdf-viewer")] viewer_state: &Arc<Mutex<viewer::ViewerState>>,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    match cmd {
        PdfCommand::FlashcardsLoadCsv {
            input_path,
            has_headers,
        } => {
            handlers::flashcards::handle_load_csv(input_path, has_headers, update_tx).await;
        }
        #[cfg(not(target_arch = "wasm32"))]
        PdfCommand::TypesetUsePdfForImpose { path } => {
            let _ = update_tx.send(PdfUpdate::TypesetReadyForImpose { path });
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
            let mut store = impose_doc_store.lock().await;
            if update_tx.should_execute() {
                handlers::impose::handle_generate_preview(options, revision, &mut store, update_tx)
                    .await;
            }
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
            handlers::viewer::handle_load(path, viewer_state, update_tx).await;
        }
        #[cfg(feature = "pdf-viewer")]
        PdfCommand::ViewerLoadBytes {
            pdf_bytes,
            install_policy,
        } => {
            handlers::viewer::handle_load_bytes(pdf_bytes, install_policy, viewer_state, update_tx)
                .await;
        }
        #[cfg(feature = "pdf-viewer")]
        PdfCommand::ViewerRenderPage {
            doc_id,
            page_index,
            render_scale,
        } => {
            handlers::viewer::handle_render_page(
                doc_id,
                page_index,
                render_scale,
                viewer_state,
                update_tx,
            )
            .await;
        }
        #[cfg(feature = "pdf-viewer")]
        PdfCommand::ViewerPrefetchPages {
            doc_id,
            page_indices,
            render_scale,
        } => {
            handlers::viewer::handle_prefetch_pages(
                doc_id,
                page_indices,
                render_scale,
                viewer_state,
                update_tx,
            )
            .await;
        }
        #[cfg(feature = "pdf-viewer")]
        PdfCommand::ViewerClose { doc_id } => {
            handlers::viewer::handle_close(doc_id, viewer_state, update_tx).await;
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
        PdfCommand::CalibrationGenerate {
            options,
            output_path,
        } => {
            let is_verification = !options.calibration.is_zero();
            match pdf_calibration::save_calibration_pdf(&options, &output_path) {
                Ok(()) => {
                    let _ = update_tx.send(PdfUpdate::CalibrationComplete {
                        path: output_path,
                        is_verification,
                    });
                }
                Err(error) => {
                    let _ = update_tx.send(PdfUpdate::Error {
                        message: format!("Calibration sheet failed: {error}"),
                    });
                }
            }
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
}
