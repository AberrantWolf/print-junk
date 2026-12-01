//! Reusable PDF preview/viewer state over `junk-libs-egui-docview`.
//!
//! A regenerated PDF is installed transactionally: the active document remains
//! visible while the worker loads and renders the logically corresponding page
//! of a pending document. Only that completed raster promotes the pending
//! document, so a preview never flashes blank or mixes metadata and pixels from
//! different revisions.

use std::{collections::HashMap, sync::Arc};

use eframe::egui;
use junk_libs_egui_docview::{DocView, PageModel, Rect, RegionId, ViewState};
use pdf_async_runtime::{DocumentId, PdfCommand, ViewerDocumentMetadata, ViewerOutlineItem};

const DEFAULT_PAGE_SIZE: (f32, f32) = (612.0, 792.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerLoadPolicy {
    ResetToStart,
    PreserveLogicalLocation,
}

struct PreviewDoc {
    doc_id: DocumentId,
    metadata: ViewerDocumentMetadata,
    command_tx: pdf_async_runtime::CommandSender,
    slot: Option<(usize, Arc<image::RgbaImage>)>,
    page_sizes: Vec<Option<(f32, f32)>>,
}

impl PreviewDoc {
    fn new(
        doc_id: DocumentId,
        metadata: ViewerDocumentMetadata,
        command_tx: pdf_async_runtime::CommandSender,
    ) -> Self {
        let page_count = metadata.page_count;
        Self {
            doc_id,
            metadata,
            command_tx,
            slot: None,
            page_sizes: vec![None; page_count],
        }
    }

    fn set_page(&mut self, page_index: usize, image: Arc<image::RgbaImage>, size_pts: (f32, f32)) {
        if size_pts.0 > 0.0
            && size_pts.1 > 0.0
            && let Some(page_size) = self.page_sizes.get_mut(page_index)
        {
            *page_size = Some(size_pts);
        }
        self.slot = Some((page_index, image));
    }

    fn request_page(&self, page_index: usize, render_scale: f32) {
        let _ = self.command_tx.send(PdfCommand::ViewerRenderPage {
            doc_id: self.doc_id,
            page_index,
            render_scale,
        });
    }
}

impl PageModel for PreviewDoc {
    fn page_count(&self) -> usize {
        self.metadata.page_count
    }

    fn page_label(&self, page: usize) -> Option<&str> {
        self.metadata.page_labels.get(page).map(String::as_str)
    }

    fn page_size(&self, page: usize) -> Option<(f32, f32)> {
        (page < self.metadata.page_count)
            .then(|| self.page_sizes[page].unwrap_or(DEFAULT_PAGE_SIZE))
    }

    fn page_bitmap(&self, page: usize) -> Option<&image::RgbaImage> {
        match &self.slot {
            Some((slot_page, image)) if *slot_page == page => Some(image),
            _ => None,
        }
    }

    fn rerender_page(&mut self, page: usize, render_scale: f32) {
        self.request_page(page, render_scale);
    }

    fn regions_on(&self, _page: usize) -> Vec<(RegionId, Rect)> {
        Vec::new()
    }
    fn add_region(&mut self, _page: usize, _rect: Rect) -> RegionId {
        RegionId(0)
    }
    fn region_rect_mut(&mut self, _id: RegionId) -> Option<&mut Rect> {
        None
    }
    fn remove_region(&mut self, _id: RegionId) {}
}

struct PendingDocument {
    doc: PreviewDoc,
    target_state: ViewState,
}

pub struct ViewerState {
    doc: PreviewDoc,
    pending: Option<PendingDocument>,
    view: DocView,
    view_state: ViewState,
    last_render_scale: f32,
    show_close_button: bool,
}

impl ViewerState {
    pub fn new(
        doc_id: DocumentId,
        metadata: ViewerDocumentMetadata,
        show_close_button: bool,
        command_tx: pdf_async_runtime::CommandSender,
    ) -> Self {
        Self {
            doc: PreviewDoc::new(doc_id, metadata, command_tx),
            pending: None,
            view: DocView::default(),
            view_state: ViewState::default(),
            last_render_scale: 1.0,
            show_close_button,
        }
    }

    pub fn current_doc_id(&self) -> DocumentId {
        self.doc.doc_id
    }

    pub fn owns_document(&self, doc_id: DocumentId) -> bool {
        self.doc.doc_id == doc_id
            || self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.doc.doc_id == doc_id)
    }

    pub fn total_pages_for(&self, doc_id: DocumentId) -> Option<usize> {
        if self.doc.doc_id == doc_id {
            Some(self.doc.metadata.page_count)
        } else {
            self.pending
                .as_ref()
                .filter(|pending| pending.doc.doc_id == doc_id)
                .map(|pending| pending.doc.metadata.page_count)
        }
    }

    pub fn document_ids(&self) -> impl Iterator<Item = DocumentId> + '_ {
        std::iter::once(self.doc.doc_id)
            .chain(self.pending.as_ref().map(|pending| pending.doc.doc_id))
    }

    pub fn begin_document(
        &mut self,
        doc_id: DocumentId,
        metadata: ViewerDocumentMetadata,
        policy: ViewerLoadPolicy,
    ) -> Option<DocumentId> {
        let mut target_state = self.view_state;
        match policy {
            ViewerLoadPolicy::ResetToStart => target_state.navigate_to(0, 0.0),
            ViewerLoadPolicy::PreserveLogicalLocation => {
                let location = capture_location(&self.doc.metadata, self.view_state);
                restore_location(&metadata, &location, &mut target_state);
            }
        }
        let pending = PendingDocument {
            doc: PreviewDoc::new(doc_id, metadata, self.doc.command_tx.clone()),
            target_state,
        };
        pending
            .doc
            .request_page(target_state.page_index, self.last_render_scale);
        self.pending.replace(pending).map(|old| old.doc.doc_id)
    }

    /// Install a worker raster. Returns the old active document when a pending
    /// document has been atomically promoted and can be closed in the worker.
    pub fn set_rendered_page(
        &mut self,
        doc_id: DocumentId,
        page_index: usize,
        image: Arc<image::RgbaImage>,
        size_pts: (f32, f32),
    ) -> Option<DocumentId> {
        if let Some(pending) = self.pending.as_mut()
            && pending.doc.doc_id == doc_id
        {
            pending.doc.set_page(page_index, image, size_pts);
            if page_index == pending.target_state.page_index {
                let pending = self.pending.take().expect("pending document exists");
                let old_doc_id = self.doc.doc_id;
                self.doc = pending.doc;
                self.view_state = pending.target_state;
                self.view.invalidate_document();
                return Some(old_doc_id);
            }
            return None;
        }
        if self.doc.doc_id == doc_id {
            self.doc.set_page(page_index, image, size_pts);
        }
        None
    }

    pub fn fail_document(&mut self, doc_id: DocumentId) -> bool {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.doc.doc_id == doc_id)
        {
            self.pending = None;
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Clone)]
struct LogicalLocation {
    preceding: Option<String>,
    following: Option<String>,
    progress: f32,
    document_fraction: f32,
}

fn keyed_outline(metadata: &ViewerDocumentMetadata) -> Vec<(String, &ViewerOutlineItem)> {
    let mut ancestors = Vec::<String>::new();
    let mut occurrences = HashMap::<String, usize>::new();
    metadata
        .outline
        .iter()
        .map(|item| {
            let depth = item.level.max(1) - 1;
            ancestors.truncate(depth);
            let title = item
                .title
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            let mut path = ancestors.join("/");
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(&title);
            let occurrence = occurrences.entry(path.clone()).or_default();
            let key = format!("{path}#{occurrence}");
            *occurrence += 1;
            ancestors.push(title);
            (key, item)
        })
        .collect()
}

fn outline_position(item: &ViewerOutlineItem) -> f32 {
    item.page_index as f32 + item.top_fraction.unwrap_or(0.0).clamp(0.0, 1.0)
}

fn capture_location(metadata: &ViewerDocumentMetadata, state: ViewState) -> LogicalLocation {
    let position = state.page_index as f32 + state.viewport_anchor.y;
    let keyed = keyed_outline(metadata);
    let preceding_index = keyed
        .iter()
        .rposition(|(_, item)| outline_position(item) <= position);
    let following_index = keyed
        .iter()
        .position(|(_, item)| outline_position(item) > position);
    let preceding = preceding_index.map(|index| keyed[index].0.clone());
    let following = following_index.map(|index| keyed[index].0.clone());
    let progress = match (preceding_index, following_index) {
        (Some(before), Some(after)) => {
            let start = outline_position(keyed[before].1);
            let end = outline_position(keyed[after].1);
            if end > start {
                ((position - start) / (end - start)).clamp(0.0, 1.0)
            } else {
                0.0
            }
        }
        _ => 0.0,
    };
    LogicalLocation {
        preceding,
        following,
        progress,
        document_fraction: (position / metadata.page_count.max(1) as f32).clamp(0.0, 1.0),
    }
}

fn restore_location(
    metadata: &ViewerDocumentMetadata,
    location: &LogicalLocation,
    state: &mut ViewState,
) {
    let keyed = keyed_outline(metadata);
    let find = |key: &Option<String>| {
        key.as_ref()
            .and_then(|key| keyed.iter().find(|(candidate, _)| candidate == key))
            .map(|(_, item)| outline_position(item))
    };
    let position = match (find(&location.preceding), find(&location.following)) {
        (Some(start), Some(end)) if end > start => {
            start + (end - start) * location.progress.clamp(0.0, 1.0)
        }
        (Some(start), _) => start,
        _ => location.document_fraction * metadata.page_count.max(1) as f32,
    };
    let max_page = metadata.page_count.saturating_sub(1);
    let page_index = (position.floor().max(0.0) as usize).min(max_page);
    state.navigate_to(page_index, position.fract());
}

pub fn show_viewer(
    ui: &mut egui::Ui,
    viewer_state: &mut Option<ViewerState>,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    let Some(state) = viewer_state else {
        ui.vertical_centered(|ui| {
            ui.add_space(50.0);
            ui.heading("PDF Viewer");
            ui.add_space(20.0);

            #[cfg(feature = "pdf-viewer")]
            {
                ui.label("Drop a PDF file here or click to open");
                ui.add_space(10.0);
                if ui.button("Open PDF…").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("PDF", &["pdf"])
                        .pick_file()
                {
                    log::info!("Loading PDF: {}", path.display());
                    let _ = command_tx.send(PdfCommand::ViewerLoad { path });
                }
            }

            #[cfg(not(feature = "pdf-viewer"))]
            ui.label("PDF viewing not available in this build");
        });
        return;
    };

    let outline = state.doc.metadata.outline.clone();
    let current_outline = outline
        .iter()
        .rfind(|item| item.page_index <= state.view_state.page_index)
        .map_or("Outline", |item| item.title.as_str());
    let mut outline_jump = None;
    let mut close_clicked = false;
    let show_close = state.show_close_button;
    let output = state
        .view
        .show_readonly(ui, &mut state.doc, &mut state.view_state, |ui| {
            if !outline.is_empty() {
                egui::ComboBox::from_id_salt("pdf_outline")
                    .selected_text(current_outline)
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for item in &outline {
                            let indent = "  ".repeat(item.level.saturating_sub(1));
                            if ui
                                .selectable_label(false, format!("{indent}{}", item.title))
                                .clicked()
                            {
                                outline_jump =
                                    Some((item.page_index, item.top_fraction.unwrap_or(0.0)));
                                ui.close();
                            }
                        }
                    });
            }
            if show_close && ui.button("Close PDF").clicked() {
                close_clicked = true;
            }
        });
    state.last_render_scale = output.render_scale;
    if let Some((page_index, top_fraction)) = outline_jump {
        state.view_state.navigate_to(page_index, top_fraction);
    }

    if state.pending.is_some() {
        crate::ui_components::notice(
            ui,
            crate::ui_components::NoticeKind::Info,
            "Updating preview… The current PDF remains available until the replacement is ready.",
        );
    }

    if close_clicked {
        for doc_id in state.document_ids() {
            let _ = command_tx.send(PdfCommand::ViewerClose { doc_id });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata(page_count: usize, outline: &[(&str, usize)]) -> ViewerDocumentMetadata {
        ViewerDocumentMetadata {
            page_count,
            outline: outline
                .iter()
                .map(|(title, page_index)| ViewerOutlineItem {
                    level: 1,
                    title: (*title).into(),
                    page_index: *page_index,
                    top_fraction: None,
                })
                .collect(),
            page_labels: (1..=page_count).map(|page| page.to_string()).collect(),
            warnings: Vec::new(),
        }
    }

    fn image() -> Arc<image::RgbaImage> {
        Arc::new(image::RgbaImage::new(10, 10))
    }

    #[test]
    fn document_swap_promotes_only_after_target_page_arrives() {
        let (tx, _rx) = pdf_async_runtime::command_channel();
        let mut viewer = ViewerState::new(DocumentId(1), metadata(10, &[]), false, tx);
        viewer.view_state.navigate_to(8, 0.25);
        viewer.set_rendered_page(DocumentId(1), 8, image(), (300.0, 600.0));
        viewer.begin_document(
            DocumentId(2),
            metadata(3, &[]),
            ViewerLoadPolicy::PreserveLogicalLocation,
        );
        assert_eq!(viewer.current_doc_id(), DocumentId(1));
        assert!(viewer.owns_document(DocumentId(2)));
        let old = viewer.set_rendered_page(DocumentId(2), 2, image(), (300.0, 600.0));
        assert_eq!(old, Some(DocumentId(1)));
        assert_eq!(viewer.current_doc_id(), DocumentId(2));
    }

    #[test]
    fn logical_location_uses_heading_progress_after_repagination() {
        let old = metadata(20, &[("One", 0), ("Two", 10)]);
        let new = metadata(30, &[("One", 2), ("Two", 22)]);
        let mut state = ViewState::default();
        state.navigate_to(5, 0.0);
        let location = capture_location(&old, state);
        restore_location(&new, &location, &mut state);
        assert_eq!(state.page_index, 12);
    }
}
