//! Shared background PDF rasterization cache and handler over `junk-libs-platen`.
//! Used identically by `pj-impose`, `pj-typeset`, and `pj-cards`.

use pj_runtime::{DocumentId, UpdateSender, ViewerCommand, ViewerUpdate};
#[cfg(feature = "pdf-viewer")]
use pj_runtime::{ViewerDocumentMetadata, ViewerOutlineItem};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct CachedPage {
    pub image: Arc<image::RgbaImage>,
    pub native_size: (f32, f32),
}

impl CachedPage {
    fn byte_len(&self) -> usize {
        self.image.as_raw().len()
    }
}

type CacheKey = (DocumentId, usize, u32);

const MAX_CACHED_PAGES: usize = 64;
const MAX_CACHE_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone)]
pub enum DocumentSource {
    File(PathBuf),
    Bytes(Arc<[u8]>),
}

pub struct ViewerBackend {
    documents: HashMap<DocumentId, DocumentSource>,
    page_cache: HashMap<CacheKey, CachedPage>,
    cache_order: VecDeque<CacheKey>,
    cache_bytes: usize,
    next_doc_id: AtomicU64,
}

impl Default for ViewerBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl ViewerBackend {
    pub fn new() -> Self {
        Self {
            documents: HashMap::new(),
            page_cache: HashMap::new(),
            cache_order: VecDeque::new(),
            cache_bytes: 0,
            next_doc_id: AtomicU64::new(0),
        }
    }

    pub fn next_id(&self) -> DocumentId {
        DocumentId(self.next_doc_id.fetch_add(1, Ordering::SeqCst))
    }

    pub fn add_document(&mut self, doc_id: DocumentId, path: PathBuf) {
        self.documents.insert(doc_id, DocumentSource::File(path));
    }

    pub fn add_document_shared_bytes(&mut self, doc_id: DocumentId, bytes: Arc<[u8]>) {
        self.documents.insert(doc_id, DocumentSource::Bytes(bytes));
    }

    pub fn get_document(&self, doc_id: DocumentId) -> Option<&DocumentSource> {
        self.documents.get(&doc_id)
    }

    pub fn add_to_cache(&mut self, key: CacheKey, page: CachedPage) {
        if let Some(old) = self.page_cache.remove(&key) {
            self.cache_bytes = self.cache_bytes.saturating_sub(old.byte_len());
            self.cache_order.retain(|k| k != &key);
        }

        let page_bytes = page.byte_len();
        while !self.cache_order.is_empty()
            && (self.cache_order.len() >= MAX_CACHED_PAGES
                || self.cache_bytes.saturating_add(page_bytes) > MAX_CACHE_BYTES)
        {
            if let Some(old_key) = self.cache_order.pop_front()
                && let Some(old) = self.page_cache.remove(&old_key)
            {
                self.cache_bytes = self.cache_bytes.saturating_sub(old.byte_len());
            }
        }

        if page_bytes > MAX_CACHE_BYTES {
            return;
        }
        self.cache_bytes += page_bytes;
        self.page_cache.insert(key, page);
        self.cache_order.push_back(key);
    }

    pub fn get_from_cache(&mut self, key: &CacheKey) -> Option<&CachedPage> {
        if self.page_cache.contains_key(key) {
            self.cache_order.retain(|k| k != key);
            self.cache_order.push_back(*key);
            self.page_cache.get(key)
        } else {
            None
        }
    }

    pub fn remove_document(&mut self, doc_id: DocumentId) {
        self.documents.remove(&doc_id);
        self.cache_order.retain(|(id, _, _)| *id != doc_id);
        self.page_cache.retain(|(id, _, _), page| {
            let keep = *id != doc_id;
            if !keep {
                self.cache_bytes = self.cache_bytes.saturating_sub(page.byte_len());
            }
            keep
        });
    }
}

pub type SharedViewerBackend = Arc<Mutex<ViewerBackend>>;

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

pub async fn handle_viewer_command<U>(
    cmd: ViewerCommand,
    state: &SharedViewerBackend,
    update_tx: &UpdateSender<U>,
    wrap: fn(ViewerUpdate) -> U,
) {
    #[cfg(feature = "pdf-viewer")]
    match cmd {
        ViewerCommand::LoadPath {
            path,
            install_policy,
        } => {
            let doc_id = state.lock().await.next_id();
            let path_for_meta = path.clone();
            match tokio::task::spawn_blocking(move || {
                junk_libs_platen::metadata::read(&path_for_meta)
            })
            .await
            {
                Ok(Ok(metadata)) => {
                    state.lock().await.add_document(doc_id, path);
                    let _ = update_tx.send_if_current(wrap(ViewerUpdate::Loaded {
                        doc_id,
                        metadata: runtime_metadata(metadata),
                        install_policy,
                    }));
                }
                Ok(Err(error)) => {
                    let _ = update_tx.send_if_current(wrap(ViewerUpdate::Failed {
                        doc_id: Some(doc_id),
                        operation: "load",
                        message: format!("Failed to load PDF: {error}"),
                    }));
                }
                Err(error) => {
                    let _ = update_tx.send_if_current(wrap(ViewerUpdate::Failed {
                        doc_id: Some(doc_id),
                        operation: "load",
                        message: format!("PDF metadata task failed: {error}"),
                    }));
                }
            }
        }
        ViewerCommand::LoadBytes {
            pdf_bytes,
            install_policy,
        } => {
            let doc_id = state.lock().await.next_id();
            let bytes = Arc::<[u8]>::from(pdf_bytes);
            let meta_bytes = bytes.clone();
            match tokio::task::spawn_blocking(move || {
                junk_libs_platen::metadata::read_from_bytes(&meta_bytes)
            })
            .await
            {
                Ok(Ok(metadata)) => {
                    state.lock().await.add_document_shared_bytes(doc_id, bytes);
                    let _ = update_tx.send_if_current(wrap(ViewerUpdate::Loaded {
                        doc_id,
                        metadata: runtime_metadata(metadata),
                        install_policy,
                    }));
                }
                Ok(Err(error)) => {
                    let _ = update_tx.send_if_current(wrap(ViewerUpdate::Failed {
                        doc_id: Some(doc_id),
                        operation: "load",
                        message: format!("Failed to load generated PDF: {error}"),
                    }));
                }
                Err(error) => {
                    let _ = update_tx.send_if_current(wrap(ViewerUpdate::Failed {
                        doc_id: Some(doc_id),
                        operation: "load",
                        message: format!("PDF metadata task failed: {error}"),
                    }));
                }
            }
        }
        ViewerCommand::RenderPage {
            doc_id,
            page_index,
            render_scale,
        } => {
            let render_scale = render_scale.max(0.25);
            let cache_key = (
                doc_id,
                page_index,
                junk_libs_platen::quantize_render_scale(render_scale),
            );

            if let Some(cached) = state.lock().await.get_from_cache(&cache_key).cloned() {
                let _ = update_tx.send_if_current(wrap(ViewerUpdate::PageRendered {
                    doc_id,
                    page_index,
                    image: cached.image,
                    render_scale,
                    page_width_pts: cached.native_size.0,
                    page_height_pts: cached.native_size.1,
                }));
                return;
            }

            let Some(source) = state.lock().await.get_document(doc_id).cloned() else {
                let _ = update_tx.send_if_current(wrap(ViewerUpdate::Failed {
                    doc_id: Some(doc_id),
                    operation: "render",
                    message: "The PDF was closed before its page could be rendered.".into(),
                }));
                return;
            };

            match tokio::task::spawn_blocking(move || {
                render_source_page(&source, page_index, render_scale)
            })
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
                    let _ = update_tx.send_if_current(wrap(ViewerUpdate::PageRendered {
                        doc_id,
                        page_index,
                        image,
                        render_scale,
                        page_width_pts: native_size.0,
                        page_height_pts: native_size.1,
                    }));
                }
                Ok(Err(error)) => {
                    let _ = update_tx.send_if_current(wrap(ViewerUpdate::Failed {
                        doc_id: Some(doc_id),
                        operation: "render",
                        message: format!("Failed to render page {}: {error}", page_index + 1),
                    }));
                }
                Err(error) => {
                    let _ = update_tx.send_if_current(wrap(ViewerUpdate::Failed {
                        doc_id: Some(doc_id),
                        operation: "render",
                        message: format!("Page-render task failed: {error}"),
                    }));
                }
            }
        }
        ViewerCommand::PrefetchPages {
            doc_id,
            page_indices,
            render_scale,
        } => {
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
                    Ok(Err(err)) => log::warn!("Prefetch failed for page {page_index}: {err}"),
                    Err(err) => log::warn!("Prefetch task panicked for page {page_index}: {err}"),
                }
            }
        }
        ViewerCommand::Close { doc_id } => {
            state.lock().await.remove_document(doc_id);
            let _ = update_tx.send(wrap(ViewerUpdate::Closed { doc_id }));
        }
    }

    #[cfg(not(feature = "pdf-viewer"))]
    {
        let _ = (cmd, state);
        let _ = update_tx.send(wrap(ViewerUpdate::Failed {
            doc_id: None,
            operation: "load",
            message: "PDF viewer is disabled in this build (enable the `pdf-viewer` feature)."
                .into(),
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_evicts_by_lru_page_limit() {
        let mut backend = ViewerBackend::new();
        for page in 0..=MAX_CACHED_PAGES {
            backend.add_to_cache(
                (DocumentId(1), page, 100),
                CachedPage {
                    image: Arc::new(image::RgbaImage::new(1, 1)),
                    native_size: (1.0, 1.0),
                },
            );
        }
        assert!(backend.get_from_cache(&(DocumentId(1), 0, 100)).is_none());
        assert!(
            backend
                .get_from_cache(&(DocumentId(1), MAX_CACHED_PAGES, 100))
                .is_some()
        );
    }
}
