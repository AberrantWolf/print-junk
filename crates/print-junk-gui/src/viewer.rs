#[cfg(feature = "pdf-viewer")]
use pdf_async_runtime::DocumentId;
#[cfg(feature = "pdf-viewer")]
use std::collections::{HashMap, VecDeque};
#[cfg(feature = "pdf-viewer")]
use std::path::PathBuf;
#[cfg(feature = "pdf-viewer")]
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

// Page rendering lives in the shared `junk-libs-platen` crate (driven from
// `handlers::viewer`). This module keeps only the UI-agnostic render *cache*
// and document registry — no renderer types appear here.

/// Cached page data
#[cfg(feature = "pdf-viewer")]
#[derive(Clone)]
pub struct CachedPage {
    pub image: Arc<image::RgbaImage>,
    pub native_size: (f32, f32),
}

#[cfg(feature = "pdf-viewer")]
impl CachedPage {
    fn byte_len(&self) -> usize {
        self.image.as_raw().len()
    }
}

/// Cache key: (document, page index, quantized zoom percentage)
#[cfg(feature = "pdf-viewer")]
type CacheKey = (DocumentId, usize, u32);

/// Keep enough neighboring pages for fast flipping without allowing a handful
/// of high-resolution spreads to consume unbounded memory.
#[cfg(feature = "pdf-viewer")]
const MAX_CACHED_PAGES: usize = 64;
#[cfg(feature = "pdf-viewer")]
const MAX_CACHE_BYTES: usize = 256 * 1024 * 1024;

/// A document source: either a file path or in-memory PDF bytes
#[cfg(feature = "pdf-viewer")]
#[derive(Clone)]
pub enum DocumentSource {
    File(PathBuf),
    Bytes(Arc<[u8]>),
}

/// State for PDF viewer functionality
#[cfg(feature = "pdf-viewer")]
pub struct ViewerState {
    documents: HashMap<DocumentId, DocumentSource>,
    page_cache: HashMap<CacheKey, CachedPage>,
    cache_order: VecDeque<CacheKey>,
    cache_bytes: usize,
    next_doc_id: AtomicU64,
}

#[cfg(feature = "pdf-viewer")]
impl ViewerState {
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
        // Remove if already exists (update LRU)
        if let Some(old) = self.page_cache.remove(&key) {
            self.cache_bytes = self.cache_bytes.saturating_sub(old.byte_len());
            self.cache_order.retain(|k| k != &key);
        }

        let page_bytes = page.byte_len();
        // Evict by both count and resident bitmap bytes. A single oversize page
        // is returned to the UI but deliberately not retained.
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
        // Add to cache
        self.cache_bytes += page_bytes;
        self.page_cache.insert(key, page);
        self.cache_order.push_back(key);
    }

    pub fn get_from_cache(&mut self, key: &CacheKey) -> Option<&CachedPage> {
        if self.page_cache.contains_key(key) {
            // Update LRU order
            self.cache_order.retain(|k| k != key);
            self.cache_order.push_back(*key);
            self.page_cache.get(key)
        } else {
            None
        }
    }

    pub fn remove_document(&mut self, doc_id: DocumentId) {
        self.documents.remove(&doc_id);
        // Remove all cached pages for this document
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

#[cfg(all(test, feature = "pdf-viewer"))]
mod tests {
    use super::*;

    fn cached_page() -> CachedPage {
        CachedPage {
            image: Arc::new(image::RgbaImage::new(1, 1)),
            native_size: (1.0, 1.0),
        }
    }

    #[test]
    fn cache_evicts_by_lru_page_limit() {
        let mut state = ViewerState::new();
        for page in 0..=MAX_CACHED_PAGES {
            state.add_to_cache((DocumentId(1), page, 100), cached_page());
        }
        assert!(state.get_from_cache(&(DocumentId(1), 0, 100)).is_none());
        assert!(
            state
                .get_from_cache(&(DocumentId(1), MAX_CACHED_PAGES, 100))
                .is_some()
        );
    }
}
