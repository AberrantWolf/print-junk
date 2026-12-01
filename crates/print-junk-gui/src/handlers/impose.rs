use pdf_async_runtime::{ImpositionJobOptions, PdfUpdate};
use pdf_impose::PdfSourceSnapshot;
use pdf_impose::{
    RenderControl, analyze_imposition, load_multiple_pdfs, render_imposition, render_preview_bytes,
};
use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
async fn run_blocking<F, T>(f: F) -> Result<T, String>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(target_arch = "wasm32")]
async fn run_blocking<F, T>(f: F) -> Result<T, String>
where
    F: FnOnce() -> T + 'static,
    T: 'static,
{
    Ok(f())
}

/// Caches loaded source documents to avoid reloading on every preview
pub struct ImposeDocStore {
    source_cache: Option<SourceDocCache>,
}

struct SourceDocCache {
    documents: Vec<PdfSourceSnapshot>,
}

impl ImposeDocStore {
    pub fn new() -> Self {
        Self { source_cache: None }
    }

    /// Fingerprint current bytes before reusing any parsed source.
    pub async fn get_or_load_sources(
        &mut self,
        paths: &[PathBuf],
    ) -> Result<&[PdfSourceSnapshot], pdf_impose::ImposeError> {
        let previous = self
            .source_cache
            .as_ref()
            .map_or(&[][..], |cache| cache.documents.as_slice());
        let documents = pdf_impose::refresh_sources(paths, previous).await?;
        Ok(&self
            .source_cache
            .insert(SourceDocCache { documents })
            .documents)
    }
}

pub async fn handle_load(input_path: PathBuf, update_tx: &pdf_async_runtime::UpdateSender) {
    match pdf_impose::load_pdf(&input_path).await {
        Ok(doc) => {
            let page_count = doc.geometry().len();
            let _ = update_tx.send(PdfUpdate::ImposeLoaded {
                doc_id: pdf_async_runtime::DocumentId(0),
                page_count,
            });
        }
        Err(e) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Failed to load PDF: {e}"),
            });
        }
    }
}

pub async fn handle_generate_preview(
    options: ImpositionJobOptions,
    revision: u64,
    doc_store: &mut ImposeDocStore,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    let _ = update_tx.send_if_current(PdfUpdate::Progress {
        operation: "Generating imposition preview".into(),
        current: 0,
        total: 1,
    });
    handle_generate_preview_inner(options, revision, doc_store, update_tx).await;
    let _ = update_tx.send_if_current(PdfUpdate::ImposePreviewFinished { revision });
}

async fn handle_generate_preview_inner(
    options: ImpositionJobOptions,
    revision: u64,
    doc_store: &mut ImposeDocStore,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    if options.input_files.is_empty() {
        let _ = update_tx.send(PdfUpdate::Error {
            message: "No input files specified".to_string(),
        });
        return;
    }

    // Get cached documents or load them (avoids reloading on every preview)
    let paths: Vec<PathBuf> = options.input_files.clone();
    let documents = match doc_store.get_or_load_sources(&paths).await {
        Ok(docs) => docs,
        Err(e) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Failed to load PDFs: {e}"),
            });
            return;
        }
    };

    let preview_documents = documents.to_vec();
    let production = options.production.clone();
    let plan = match run_blocking(move || analyze_imposition(&preview_documents, &production)).await
    {
        Ok(Ok(plan)) => plan,
        Err(e) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Preflight task failed: {e}"),
            });
            return;
        }
        Ok(Err(e)) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Preflight failed: {e}"),
            });
            return;
        }
    };
    let _ = update_tx.send_if_current(PdfUpdate::ImposePlanAnalyzed {
        plan: Box::new(plan.clone()),
    });
    if plan.has_blocking_errors() {
        return;
    }
    let render_control = RenderControl::never_cancelled();
    let worker_control = render_control.clone();
    #[cfg(not(target_arch = "wasm32"))]
    let cancellation_control = render_control.clone();
    #[cfg(not(target_arch = "wasm32"))]
    let ownership = update_tx.clone();
    #[cfg(not(target_arch = "wasm32"))]
    let cancellation_watch = tokio::spawn(async move {
        while ownership.should_execute() {
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        cancellation_control.cancel();
    });
    let rendered_result = run_blocking(move || render_preview_bytes(&plan, &worker_control)).await;
    #[cfg(not(target_arch = "wasm32"))]
    cancellation_watch.abort();
    let (pdf_bytes, page_count) = match rendered_result {
        Ok(Ok(Some(preview))) => preview,
        Ok(Ok(None) | Err(pdf_impose::ImposeError::Cancelled)) => return,
        Err(e) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Preview task failed: {e}"),
            });
            return;
        }
        Ok(Err(e)) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Failed to generate preview: {e}"),
            });
            return;
        }
    };

    let _ = update_tx.send_if_current(PdfUpdate::ImposePreviewGenerated {
        pdf_bytes,
        page_count,
        revision,
    });
}

pub async fn handle_generate(
    options: ImpositionJobOptions,
    output_path: PathBuf,
    preview_sources: Vec<pdf_impose::SourceFingerprint>,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    if options.input_files.is_empty() {
        let _ = update_tx.send(PdfUpdate::Error {
            message: "No input files specified".to_string(),
        });
        return;
    }

    let _ = update_tx.send(PdfUpdate::Progress {
        operation: "Loading PDFs".to_string(),
        current: 0,
        total: options.input_files.len(),
    });

    // Load documents
    let paths: Vec<PathBuf> = options.input_files.clone();
    let documents = match load_multiple_pdfs(&paths).await {
        Ok(docs) => docs,
        Err(e) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Failed to load PDFs: {e}"),
            });
            return;
        }
    };

    if documents
        .iter()
        .map(PdfSourceSnapshot::fingerprint)
        .collect::<Vec<_>>()
        != preview_sources
    {
        let _ = update_tx.send(PdfUpdate::Error {message: "Source files changed since preview; regenerate and review the preview before exporting".into()});
        return;
    }
    let _ = update_tx.send(PdfUpdate::Progress {
        operation: "Imposing and saving".to_string(),
        current: 1,
        total: 2,
    });

    let production = options.production.clone();
    let analysis_documents = documents.clone();
    let plan =
        match run_blocking(move || analyze_imposition(&analysis_documents, &production)).await {
            Ok(Ok(plan)) => plan,
            Err(e) => {
                let _ = update_tx.send(PdfUpdate::Error {
                    message: format!("Preflight task failed: {e}"),
                });
                return;
            }
            Ok(Err(e)) => {
                let _ = update_tx.send(PdfUpdate::Error {
                    message: format!("Preflight failed: {e}"),
                });
                return;
            }
        };
    let _ = update_tx.send(PdfUpdate::ImposePlanAnalyzed {
        plan: Box::new(plan.clone()),
    });
    if plan.has_blocking_errors() {
        return;
    }
    let render_plan = plan.clone();
    let rendered = match run_blocking(move || {
        render_imposition(&render_plan, &RenderControl::never_cancelled())
    })
    .await
    {
        Ok(Ok(output)) => output,
        Err(e) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Imposition task failed: {e}"),
            });
            return;
        }
        Ok(Err(e)) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Failed to impose PDF: {e}"),
            });
            return;
        }
    };
    let destination = output_path.clone();
    let saved_paths = match run_blocking(move || rendered.save(&destination)).await {
        Ok(Ok(paths)) => paths,
        Ok(Err(error)) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Failed to publish imposition outputs: {error}"),
            });
            return;
        }
        Err(error) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Imposition publish task failed: {error}"),
            });
            return;
        }
    };

    let primary_path = saved_paths
        .first()
        .cloned()
        .unwrap_or_else(|| output_path.clone());

    if saved_paths.len() > 1 {
        log::info!("Saved {} signature-split PDFs:", saved_paths.len());
        for p in &saved_paths {
            log::info!("  {}", p.display());
        }
    }

    let _ = update_tx.send(PdfUpdate::ImposeComplete { path: primary_path });
}

pub async fn handle_load_config(path: PathBuf, update_tx: &pdf_async_runtime::UpdateSender) {
    match ImpositionJobOptions::load(&path).await {
        Ok(options) => {
            let _ = update_tx.send(PdfUpdate::ImposeConfigLoaded { options });
        }
        Err(e) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Failed to load configuration: {e}"),
            });
        }
    }
}

pub async fn handle_calculate_stats(
    options: ImpositionJobOptions,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    if options.input_files.is_empty() {
        return;
    }

    // Load documents
    let paths: Vec<PathBuf> = options.input_files.clone();
    let documents = match load_multiple_pdfs(&paths).await {
        Ok(docs) => docs,
        Err(e) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Failed to load PDFs for stats: {e}"),
            });
            return;
        }
    };

    // Calculate statistics
    let production = options.production.clone();
    match run_blocking(move || analyze_imposition(&documents, &production)).await {
        Ok(Ok(plan)) => {
            let _ = update_tx.send(PdfUpdate::ImposePlanAnalyzed {
                plan: Box::new(plan),
            });
        }
        Ok(Err(e)) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Failed to calculate statistics: {e}"),
            });
        }
        Err(e) => {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Statistics task failed: {e}"),
            });
        }
    }
}
