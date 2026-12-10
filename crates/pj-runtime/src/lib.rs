//! Domain-agnostic async UI/worker job coordination and viewer primitives.
//!
//! Each studio app defines its own `Command` (implementing [`RoutedCommand`])
//! and `Update` enums, keeping `pj-impose` and `pj-cards` completely free of
//! `pj-typesetting` and `pj-import` dependencies.

use std::path::PathBuf;
use std::sync::Arc;

mod jobs;
pub use jobs::*;

/// Handle to a loaded preview/viewer PDF document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DocumentId(pub u64);

/// One local PDF outline destination exposed to the viewer.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewerOutlineItem {
    pub level: usize,
    pub title: String,
    pub page_index: usize,
    pub top_fraction: Option<f32>,
}

/// Navigation metadata loaded before the first page raster is requested.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewerDocumentMetadata {
    pub page_count: usize,
    pub outline: Vec<ViewerOutlineItem>,
    pub page_labels: Vec<String>,
    pub warnings: Vec<String>,
}

/// How an updated preview document installs relative to the current scroll/page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerInstallPolicy {
    ResetToStart,
    PreserveLogicalLocation,
}

/// Shared viewer worker commands embeddable in any app's command enum.
#[derive(Debug, Clone)]
pub enum ViewerCommand {
    LoadPath {
        path: PathBuf,
        install_policy: ViewerInstallPolicy,
    },
    LoadBytes {
        pdf_bytes: Vec<u8>,
        install_policy: ViewerInstallPolicy,
    },
    RenderPage {
        doc_id: DocumentId,
        page_index: usize,
        render_scale: f32,
    },
    PrefetchPages {
        doc_id: DocumentId,
        page_indices: Vec<usize>,
        render_scale: f32,
    },
    Close {
        doc_id: DocumentId,
    },
}

impl RoutedCommand for ViewerCommand {
    fn job_lane(&self) -> (DestinationId, RequestLane, Option<u64>) {
        match self {
            Self::LoadPath { .. } | Self::LoadBytes { .. } => {
                (DestinationId::Viewer, RequestLane::ViewerLoad, None)
            }
            Self::RenderPage { doc_id, .. } => (
                DestinationId::ViewerDocument(*doc_id),
                RequestLane::ViewerRender,
                None,
            ),
            Self::PrefetchPages { doc_id, .. } => (
                DestinationId::ViewerDocument(*doc_id),
                RequestLane::Prefetch,
                None,
            ),
            Self::Close { doc_id } => (
                DestinationId::ViewerDocument(*doc_id),
                RequestLane::Close,
                None,
            ),
        }
    }
}

/// Shared viewer worker updates embeddable in any app's update enum.
#[derive(Debug, Clone)]
pub enum ViewerUpdate {
    Loaded {
        doc_id: DocumentId,
        metadata: ViewerDocumentMetadata,
        install_policy: ViewerInstallPolicy,
    },
    PageRendered {
        doc_id: DocumentId,
        page_index: usize,
        image: Arc<image::RgbaImage>,
        render_scale: f32,
        page_width_pts: f32,
        page_height_pts: f32,
    },
    Closed {
        doc_id: DocumentId,
    },
    Failed {
        doc_id: Option<DocumentId>,
        operation: &'static str,
        message: String,
    },
}
