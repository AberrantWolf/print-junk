use lopdf::Document;
use pdf_async_runtime::{ImpositionJobOptions, PdfUpdate};
use pdf_impose::{
    BleedRepair, OutputRole, PlannedOutput, RasterResolution, analyze_imposition,
    load_multiple_pdfs, render_imposition,
};
use std::path::PathBuf;
use tokio::sync::mpsc;

/// Caches loaded source documents to avoid reloading on every preview
pub struct ImposeDocStore {
    source_cache: Option<SourceDocCache>,
}

struct SourceDocCache {
    paths: Vec<PathBuf>,
    documents: Vec<Document>,
}

impl ImposeDocStore {
    pub fn new() -> Self {
        Self { source_cache: None }
    }

    /// Get cached source documents if the paths match, otherwise load and cache
    pub async fn get_or_load_sources(
        &mut self,
        paths: &[PathBuf],
    ) -> Result<&[Document], pdf_impose::ImposeError> {
        let cache_valid = self.source_cache.as_ref().is_some_and(|c| c.paths == paths);

        if cache_valid {
            log::debug!("Using cached source documents");
        } else {
            log::debug!("Loading source documents (cache miss or paths changed)");
            let documents = load_multiple_pdfs(paths).await?;
            self.source_cache = Some(SourceDocCache {
                paths: paths.to_vec(),
                documents,
            });
        }

        Ok(&self.source_cache.as_ref().unwrap().documents)
    }
}

pub async fn handle_load(input_path: PathBuf, update_tx: &mpsc::UnboundedSender<PdfUpdate>) {
    match pdf_impose::load_pdf(&input_path).await {
        Ok(doc) => {
            let page_count = doc.get_pages().len();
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
    update_tx: &mpsc::UnboundedSender<PdfUpdate>,
) {
    let _ = update_tx.send(PdfUpdate::Progress {
        operation: "Generating imposition preview".into(),
        current: 0,
        total: 1,
    });
    handle_generate_preview_inner(options, revision, doc_store, update_tx).await;
    let _ = update_tx.send(PdfUpdate::ImposePreviewFinished { revision });
}

async fn handle_generate_preview_inner(
    options: ImpositionJobOptions,
    revision: u64,
    doc_store: &mut ImposeDocStore,
    update_tx: &mpsc::UnboundedSender<PdfUpdate>,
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
    let plan = match tokio::task::spawn_blocking(move || {
        analyze_imposition(&preview_documents, &production)
    })
    .await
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
    let _ = update_tx.send(PdfUpdate::ImposePlanAnalyzed {
        plan: Box::new(plan.clone()),
    });
    if plan.has_blocking_errors() {
        return;
    }
    let render_documents = documents.to_vec();
    let mut render_plan = plan.clone();
    if matches!(
        render_plan.options.bleed.repair,
        BleedRepair::RasterMirror | BleedRepair::RasterRepeatEdge
    ) {
        render_plan.options.bleed.raster_resolution = RasterResolution(72);
    }
    render_plan.outputs = vec![PlannedOutput {
        role: OutputRole::Interleaved,
        printer_pages: (0..render_plan.printer_pages.len()).collect(),
        filename_suffix: "",
    }];
    let mut rendered = match tokio::task::spawn_blocking(move || {
        render_imposition(&render_documents, &render_plan)
    })
    .await
    {
        Ok(Ok(output)) => output,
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
    let Some(mut preview_document) = rendered.documents.pop().map(|output| output.document) else {
        return;
    };
    let page_count = preview_document.get_pages().len();
    // Serialize to bytes for in-memory viewer loading (no disk round-trip)
    let mut pdf_bytes = Vec::new();
    if let Err(e) = preview_document.save_to(&mut pdf_bytes) {
        let _ = update_tx.send(PdfUpdate::Error {
            message: format!("Failed to serialize preview: {e}"),
        });
        return;
    }

    let _ = update_tx.send(PdfUpdate::ImposePreviewGenerated {
        pdf_bytes,
        page_count,
        revision,
    });
}

pub async fn handle_generate(
    options: ImpositionJobOptions,
    output_path: PathBuf,
    update_tx: &mpsc::UnboundedSender<PdfUpdate>,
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

    let _ = update_tx.send(PdfUpdate::Progress {
        operation: "Imposing and saving".to_string(),
        current: 1,
        total: 2,
    });

    let production = options.production.clone();
    let analysis_documents = documents.clone();
    let plan = match tokio::task::spawn_blocking(move || {
        analyze_imposition(&analysis_documents, &production)
    })
    .await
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
    let _ = update_tx.send(PdfUpdate::ImposePlanAnalyzed {
        plan: Box::new(plan.clone()),
    });
    if plan.has_blocking_errors() {
        return;
    }
    let render_plan = plan.clone();
    let rendered = match tokio::task::spawn_blocking(move || {
        render_imposition(&documents, &render_plan)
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
    let mut saved_paths = Vec::new();
    for mut output in rendered.documents {
        let path = role_path(&output_path, output.filename_suffix);
        if let Err(e) = output.document.save(&path) {
            let _ = update_tx.send(PdfUpdate::Error {
                message: format!("Failed to save {}: {e}", path.display()),
            });
            return;
        }
        saved_paths.push(path);
    }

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

pub async fn handle_load_config(path: PathBuf, update_tx: &mpsc::UnboundedSender<PdfUpdate>) {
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
    update_tx: &mpsc::UnboundedSender<PdfUpdate>,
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
    match tokio::task::spawn_blocking(move || analyze_imposition(&documents, &production)).await {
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

fn role_path(base: &std::path::Path, suffix: &str) -> PathBuf {
    if suffix.is_empty() {
        return base.to_path_buf();
    }
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("imposed");
    let extension = base.extension().and_then(|s| s.to_str()).unwrap_or("pdf");
    base.with_file_name(format!("{stem}{suffix}.{extension}"))
}
