use pdf_async_runtime::PdfUpdate;

#[cfg(feature = "pdf-viewer")]
use pdf_async_runtime::{ViewerDocumentMetadata, ViewerInstallPolicy, ViewerOutlineItem};

#[cfg(feature = "pdf-viewer")]
use crate::viewer::{CachedPage, DocumentSource, ViewerState};
#[cfg(feature = "pdf-viewer")]
use pdf_async_runtime::DocumentId;
#[cfg(feature = "pdf-viewer")]
use std::{path::PathBuf, sync::Arc};
#[cfg(feature = "pdf-viewer")]
use tokio::sync::Mutex;

#[cfg(feature = "pdf-viewer")]
type SharedViewerState = Arc<Mutex<ViewerState>>;

/// Render one page at `render_scale` pixels per point. The source and returned
/// image are shared pointers, so regenerated in-memory PDFs and cache hits never
/// copy a complete document or raster buffer.
#[cfg(feature = "pdf-viewer")]
fn render_source_page(
    source: &DocumentSource,
    page_index: usize,
    render_scale: f32,
) -> anyhow::Result<(Arc<image::RgbaImage>, (f32, f32))> {
    let (image, native_size) = match source {
        DocumentSource::File(path) => {
            junk_libs_platen::render_page_bitmap(path, page_index, render_scale)?
        }
        DocumentSource::Bytes(bytes) => {
            junk_libs_platen::render_page_bitmap_from_bytes(bytes, page_index, render_scale)?
        }
    };
    Ok((Arc::new(image), native_size))
}

#[cfg(feature = "pdf-viewer")]
fn runtime_metadata(metadata: junk_libs_platen::PdfMetadata) -> ViewerDocumentMetadata {
    ViewerDocumentMetadata {
        page_count: metadata.page_count,
        outline: metadata
            .outline
            .into_iter()
            .map(|item| ViewerOutlineItem {
                level: item.level,
                title: item.title,
                page_index: item.page_index,
                top_fraction: item.top_fraction,
            })
            .collect(),
        page_labels: metadata.page_labels,
        warnings: metadata.warnings,
    }
}

#[cfg(feature = "pdf-viewer")]
pub async fn handle_load(
    path: PathBuf,
    state: &SharedViewerState,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    let doc_id = state.lock().await.next_id();
    let path_for_metadata = path.clone();
    match tokio::task::spawn_blocking(move || junk_libs_platen::metadata::read(&path_for_metadata))
        .await
    {
        Ok(Ok(metadata)) => {
            state.lock().await.add_document(doc_id, path);
            let _ = update_tx.send_if_current(PdfUpdate::ViewerLoaded {
                doc_id,
                metadata: runtime_metadata(metadata),
                install_policy: ViewerInstallPolicy::ResetToStart,
            });
        }
        Ok(Err(error)) => {
            let _ = update_tx.send_if_current(PdfUpdate::ViewerFailed {
                doc_id: Some(doc_id),
                operation: "load",
                message: format!("Failed to load PDF: {error}"),
            });
        }
        Err(error) => {
            let _ = update_tx.send_if_current(PdfUpdate::ViewerFailed {
                doc_id: Some(doc_id),
                operation: "load",
                message: format!("PDF metadata task failed: {error}"),
            });
        }
    }
}

#[cfg(feature = "pdf-viewer")]
pub async fn handle_load_bytes(
    pdf_bytes: Vec<u8>,
    install_policy: ViewerInstallPolicy,
    state: &SharedViewerState,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    let doc_id = state.lock().await.next_id();
    let bytes = Arc::<[u8]>::from(pdf_bytes);
    let metadata_bytes = bytes.clone();
    match tokio::task::spawn_blocking(move || {
        junk_libs_platen::metadata::read_from_bytes(&metadata_bytes)
    })
    .await
    {
        Ok(Ok(metadata)) => {
            state.lock().await.add_document_shared_bytes(doc_id, bytes);
            let _ = update_tx.send_if_current(PdfUpdate::ViewerLoaded {
                doc_id,
                metadata: runtime_metadata(metadata),
                install_policy,
            });
        }
        Ok(Err(error)) => {
            let _ = update_tx.send_if_current(PdfUpdate::ViewerFailed {
                doc_id: Some(doc_id),
                operation: "load",
                message: format!("Failed to load generated PDF: {error}"),
            });
        }
        Err(error) => {
            let _ = update_tx.send_if_current(PdfUpdate::ViewerFailed {
                doc_id: Some(doc_id),
                operation: "load",
                message: format!("PDF metadata task failed: {error}"),
            });
        }
    }
}

#[cfg(feature = "pdf-viewer")]
pub async fn handle_render_page(
    doc_id: DocumentId,
    page_index: usize,
    render_scale: f32,
    state: &SharedViewerState,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    let render_scale = render_scale.max(0.25);
    let cache_key = (
        doc_id,
        page_index,
        junk_libs_platen::quantize_render_scale(render_scale),
    );

    if let Some(cached) = state.lock().await.get_from_cache(&cache_key).cloned() {
        let _ = update_tx.send_if_current(PdfUpdate::ViewerPageRendered {
            doc_id,
            page_index,
            image: cached.image,
            render_scale,
            page_width_pts: cached.native_size.0,
            page_height_pts: cached.native_size.1,
        });
        return;
    }

    let Some(source) = state.lock().await.get_document(doc_id).cloned() else {
        let _ = update_tx.send_if_current(PdfUpdate::ViewerFailed {
            doc_id: Some(doc_id),
            operation: "render",
            message: "The PDF was closed before its page could be rendered.".into(),
        });
        return;
    };
    match tokio::task::spawn_blocking(move || render_source_page(&source, page_index, render_scale))
        .await
    {
        Ok(Ok((image, native_size))) => {
            state.lock().await.add_to_cache(
                cache_key,
                CachedPage {
                    image: image.clone(),
                    native_size,
                },
            );
            let _ = update_tx.send_if_current(PdfUpdate::ViewerPageRendered {
                doc_id,
                page_index,
                image,
                render_scale,
                page_width_pts: native_size.0,
                page_height_pts: native_size.1,
            });
        }
        Ok(Err(error)) => {
            let _ = update_tx.send_if_current(PdfUpdate::ViewerFailed {
                doc_id: Some(doc_id),
                operation: "render",
                message: format!("Failed to render page {}: {error}", page_index + 1),
            });
        }
        Err(error) => {
            let _ = update_tx.send_if_current(PdfUpdate::ViewerFailed {
                doc_id: Some(doc_id),
                operation: "render",
                message: format!("Page-render task failed: {error}"),
            });
        }
    }
}

/// Warm neighboring pages without sending UI updates. Staleness is checked
/// between every page so a superseded prefetch batch stops promptly.
#[cfg(feature = "pdf-viewer")]
pub async fn handle_prefetch_pages(
    doc_id: DocumentId,
    page_indices: Vec<usize>,
    render_scale: f32,
    state: &SharedViewerState,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    let render_scale = render_scale.max(0.25);
    let quantized = junk_libs_platen::quantize_render_scale(render_scale);

    for page_index in page_indices {
        if !update_tx.should_execute() {
            break;
        }
        let cache_key = (doc_id, page_index, quantized);
        if state.lock().await.get_from_cache(&cache_key).is_some() {
            continue;
        }
        let Some(source) = state.lock().await.get_document(doc_id).cloned() else {
            break;
        };
        match tokio::task::spawn_blocking(move || {
            render_source_page(&source, page_index, render_scale)
        })
        .await
        {
            Ok(Ok((image, native_size))) if update_tx.should_execute() => {
                state
                    .lock()
                    .await
                    .add_to_cache(cache_key, CachedPage { image, native_size });
            }
            Ok(Ok(_)) => break,
            Ok(Err(error)) => log::warn!("Failed to prefetch page {page_index}: {error}"),
            Err(error) => log::warn!("Prefetch task failed for page {page_index}: {error}"),
        }
    }
}

#[cfg(feature = "pdf-viewer")]
pub async fn handle_close(
    doc_id: DocumentId,
    state: &SharedViewerState,
    update_tx: &pdf_async_runtime::UpdateSender,
) {
    state.lock().await.remove_document(doc_id);
    let _ = update_tx.send(PdfUpdate::ViewerClosed { doc_id });
}

#[cfg(not(feature = "pdf-viewer"))]
pub fn handle_viewer_unavailable(update_tx: &pdf_async_runtime::UpdateSender) {
    let _ = update_tx.send(PdfUpdate::ViewerFailed {
        doc_id: None,
        operation: "load",
        message: "PDF viewer not available (pdf-viewer feature disabled)".to_string(),
    });
}
