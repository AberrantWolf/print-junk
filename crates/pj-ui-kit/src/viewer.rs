//! Transactional Press-Bed PDF viewer with screen-space vector overlay support.
//!
//! Uses `junk-libs-egui-docview` (`ViewState`, `ZoomMode`, `NormalizedPagePoint`)
//! for persistent zoom/anchor navigation, while rendering the page canvas with an
//! optional screen-space `OverlayPainter` callback so `pj-impose` and `pj-cards`
//! can paint crisp 1 px fold lines, trim/bleed boxes, orientation arrows, and
//! duplex X-ray overlays directly over the proof without re-rasterizing PDFs.

use std::{collections::HashMap, sync::Arc};

use eframe::egui;
use egui::{Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, vec2};
use junk_libs_egui_docview::{NormalizedPagePoint, ViewState, ZoomMode};
use pj_runtime::{
    DocumentId, ViewerCommand, ViewerDocumentMetadata, ViewerInstallPolicy, ViewerOutlineItem,
    ViewerUpdate,
};

use crate::theme::{HAIRLINE, INK_DEEP, NEWSPRINT, VERMILION};

const DEFAULT_PAGE_SIZE: (f32, f32) = (612.0, 792.0);
const MIN_ZOOM: f32 = 0.12;
const MAX_ZOOM: f32 = 8.0;
const ZOOM_STEP: f32 = 1.25;
const MIN_RENDER_SCALE: f32 = 1.0;
const MAX_RENDER_SCALE: f32 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerLoadPolicy {
    ResetToStart,
    PreserveLogicalLocation,
}

impl From<ViewerInstallPolicy> for ViewerLoadPolicy {
    fn from(value: ViewerInstallPolicy) -> Self {
        match value {
            ViewerInstallPolicy::ResetToStart => Self::ResetToStart,
            ViewerInstallPolicy::PreserveLogicalLocation => Self::PreserveLogicalLocation,
        }
    }
}

/// Optional screen-space vector overlay painter invoked right after the page
/// bitmap is drawn: `(painter, screen_page_rect, page_size_pts, page_index)`.
pub type OverlayPainter<'a> = &'a mut dyn FnMut(&egui::Painter, egui::Rect, (f32, f32), usize);

struct PreviewDoc {
    doc_id: DocumentId,
    metadata: ViewerDocumentMetadata,
    slot: Option<(usize, Arc<image::RgbaImage>, f32)>,
    page_sizes: Vec<Option<(f32, f32)>>,
}

impl PreviewDoc {
    fn new(doc_id: DocumentId, metadata: ViewerDocumentMetadata) -> Self {
        let page_count = metadata.page_count;
        Self {
            doc_id,
            metadata,
            slot: None,
            page_sizes: vec![None; page_count],
        }
    }

    fn set_page(
        &mut self,
        page_index: usize,
        image: Arc<image::RgbaImage>,
        render_scale: f32,
        size_pts: (f32, f32),
    ) {
        if size_pts.0 > 0.0
            && size_pts.1 > 0.0
            && let Some(page_size) = self.page_sizes.get_mut(page_index)
        {
            *page_size = Some(size_pts);
        }
        self.slot = Some((page_index, image, render_scale));
    }

    fn page_size(&self, page: usize) -> (f32, f32) {
        self.page_sizes
            .get(page)
            .copied()
            .flatten()
            .unwrap_or(DEFAULT_PAGE_SIZE)
    }

    fn page_bitmap(&self, page: usize) -> Option<(&image::RgbaImage, f32)> {
        match &self.slot {
            Some((slot_page, image, scale)) if *slot_page == page => Some((image, *scale)),
            _ => None,
        }
    }
}

struct PendingDocument {
    doc: PreviewDoc,
    target_state: ViewState,
}

pub struct ViewerState {
    doc: PreviewDoc,
    pending: Option<PendingDocument>,
    pub view_state: ViewState,
    texture: Option<egui::TextureHandle>,
    texture_doc: DocumentId,
    texture_page: usize,
    texture_scale: f32,
    requested: Option<(DocumentId, usize, u32)>,
    resolved_zoom: f32,
    last_render_scale: f32,
    scroll_offset: Vec2,
    restore_anchor: bool,
    last_page: Option<usize>,
    panning: bool,
}

impl ViewerState {
    pub fn new(doc_id: DocumentId, metadata: ViewerDocumentMetadata) -> Self {
        let view_state = ViewState {
            zoom_mode: ZoomMode::FitPage,
            ..ViewState::default()
        };
        Self {
            doc: PreviewDoc::new(doc_id, metadata),
            pending: None,
            view_state,
            texture: None,
            texture_doc: doc_id,
            texture_page: usize::MAX,
            texture_scale: 0.0,
            requested: None,
            resolved_zoom: 1.0,
            last_render_scale: 1.5,
            scroll_offset: Vec2::ZERO,
            restore_anchor: true,
            last_page: None,
            panning: false,
        }
    }

    pub fn current_doc_id(&self) -> DocumentId {
        self.doc.doc_id
    }

    pub fn page_count(&self) -> usize {
        self.doc.metadata.page_count
    }

    pub fn page_index(&self) -> usize {
        self.view_state.page_index
    }

    pub fn navigate_to_page(&mut self, page_index: usize) {
        let clamped = page_index.min(self.doc.metadata.page_count.saturating_sub(1));
        if self.view_state.page_index != clamped {
            self.view_state.navigate_to(clamped, 0.0);
            self.restore_anchor = true;
        }
    }

    pub fn owns_document(&self, doc_id: DocumentId) -> bool {
        self.doc.doc_id == doc_id
            || self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.doc.doc_id == doc_id)
    }

    pub fn document_ids(&self) -> impl Iterator<Item = DocumentId> + '_ {
        std::iter::once(self.doc.doc_id)
            .chain(self.pending.as_ref().map(|pending| pending.doc.doc_id))
    }

    /// Apply a `ViewerUpdate` arriving from the worker. Any viewer commands that
    /// should be dispatched back (such as initial pending page render, neighbor
    /// prefetch, or closing an evicted document) are pushed via `emit`.
    pub fn apply_update(
        slot: &mut Option<Self>,
        update: ViewerUpdate,
        mut emit: impl FnMut(ViewerCommand),
    ) -> Option<String> {
        match update {
            ViewerUpdate::Loaded {
                doc_id,
                metadata,
                install_policy,
            } => {
                if metadata.page_count == 0 {
                    emit(ViewerCommand::Close { doc_id });
                    return Some("Loaded PDF has 0 pages.".into());
                }
                if let Some(existing) = slot.as_mut() {
                    let (evicted, target_page, scale) =
                        existing.begin_document(doc_id, metadata, install_policy.into());
                    if let Some(old_pending) = evicted {
                        emit(ViewerCommand::Close {
                            doc_id: old_pending,
                        });
                    }
                    emit(ViewerCommand::RenderPage {
                        doc_id,
                        page_index: target_page,
                        render_scale: scale,
                    });
                } else {
                    let viewer = Self::new(doc_id, metadata);
                    let scale = viewer.last_render_scale;
                    *slot = Some(viewer);
                    emit(ViewerCommand::RenderPage {
                        doc_id,
                        page_index: 0,
                        render_scale: scale,
                    });
                }
                None
            }
            ViewerUpdate::PageRendered {
                doc_id,
                page_index,
                image,
                render_scale,
                page_width_pts,
                page_height_pts,
            } => {
                if let Some(viewer) = slot.as_mut() {
                    if let Some(old_active) = viewer.set_rendered_page(
                        doc_id,
                        page_index,
                        image,
                        render_scale,
                        (page_width_pts, page_height_pts),
                    ) {
                        emit(ViewerCommand::Close { doc_id: old_active });
                    }
                    if viewer.current_doc_id() == doc_id {
                        let total = viewer.page_count();
                        let mut neighbors = Vec::new();
                        if page_index + 1 < total {
                            neighbors.push(page_index + 1);
                        }
                        if page_index > 0 {
                            neighbors.push(page_index - 1);
                        }
                        if !neighbors.is_empty() {
                            emit(ViewerCommand::PrefetchPages {
                                doc_id,
                                page_indices: neighbors,
                                render_scale,
                            });
                        }
                    }
                }
                None
            }
            ViewerUpdate::Failed {
                doc_id, message, ..
            } => {
                if let (Some(viewer), Some(id)) = (slot.as_mut(), doc_id) {
                    viewer.fail_document(id);
                }
                Some(message)
            }
            ViewerUpdate::Closed { doc_id } => {
                if slot.as_ref().is_some_and(|v| v.current_doc_id() == doc_id) {
                    *slot = None;
                }
                None
            }
        }
    }

    pub fn begin_document(
        &mut self,
        doc_id: DocumentId,
        metadata: ViewerDocumentMetadata,
        policy: ViewerLoadPolicy,
    ) -> (Option<DocumentId>, usize, f32) {
        let mut target_state = self.view_state;
        match policy {
            ViewerLoadPolicy::ResetToStart => target_state.navigate_to(0, 0.0),
            ViewerLoadPolicy::PreserveLogicalLocation => {
                let location = capture_location(&self.doc.metadata, self.view_state);
                restore_location(&metadata, &location, &mut target_state);
            }
        }
        let target_page = target_state.page_index;
        let pending = PendingDocument {
            doc: PreviewDoc::new(doc_id, metadata),
            target_state,
        };
        let evicted = self.pending.replace(pending).map(|old| old.doc.doc_id);
        (evicted, target_page, self.last_render_scale)
    }

    pub fn set_rendered_page(
        &mut self,
        doc_id: DocumentId,
        page_index: usize,
        image: Arc<image::RgbaImage>,
        render_scale: f32,
        size_pts: (f32, f32),
    ) -> Option<DocumentId> {
        if let Some(pending) = self.pending.as_mut()
            && pending.doc.doc_id == doc_id
        {
            pending
                .doc
                .set_page(page_index, image, render_scale, size_pts);
            if page_index == pending.target_state.page_index {
                let pending = self.pending.take().expect("pending document exists");
                let old_doc_id = self.doc.doc_id;
                self.doc = pending.doc;
                self.view_state = pending.target_state;
                self.texture = None;
                self.requested = None;
                self.restore_anchor = true;
                self.last_page = None;
                return Some(old_doc_id);
            }
            return None;
        }
        if self.doc.doc_id == doc_id {
            self.doc.set_page(page_index, image, render_scale, size_pts);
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

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        mut emit: impl FnMut(ViewerCommand),
        extra_toolbar: impl FnOnce(&mut egui::Ui, &mut ViewState),
        mut overlay: Option<OverlayPainter<'_>>,
    ) {
        let total_pages = self.doc.metadata.page_count;
        self.view_state.page_index = self
            .view_state
            .page_index
            .min(total_pages.saturating_sub(1));

        let mut zoom_factor = 1.0_f32;
        let outline = self.doc.metadata.outline.clone();
        let current_outline = outline
            .iter()
            .rfind(|item| item.page_index <= self.view_state.page_index)
            .map_or("Outline", |item| item.title.as_str());
        let mut outline_jump = None;

        // --- Proof Control Bar -----------------------------------------------
        egui::Frame::new()
            .fill(crate::theme::INK)
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .inner_margin(egui::Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let last_page = total_pages.saturating_sub(1);
                    if ui
                        .add_enabled(self.view_state.page_index > 0, egui::Button::new("⏮"))
                        .on_hover_text("First page")
                        .clicked()
                    {
                        self.view_state.navigate_to(0, 0.0);
                    }
                    if ui
                        .add_enabled(self.view_state.page_index > 0, egui::Button::new("◀"))
                        .on_hover_text("Previous page")
                        .clicked()
                    {
                        self.view_state
                            .navigate_to(self.view_state.page_index - 1, 0.0);
                    }
                    let mut page_num = self.view_state.page_index + 1;
                    if ui
                        .add_enabled(
                            total_pages > 0,
                            egui::DragValue::new(&mut page_num)
                                .range(1..=total_pages.max(1))
                                .speed(0.2),
                        )
                        .changed()
                    {
                        self.view_state.navigate_to(page_num.saturating_sub(1), 0.0);
                    }
                    ui.label(
                        egui::RichText::new(format!("/ {total_pages}"))
                            .color(NEWSPRINT)
                            .monospace(),
                    );
                    if ui
                        .add_enabled(
                            self.view_state.page_index < last_page,
                            egui::Button::new("▶"),
                        )
                        .on_hover_text("Next page")
                        .clicked()
                    {
                        self.view_state
                            .navigate_to(self.view_state.page_index + 1, 0.0);
                    }
                    if ui
                        .add_enabled(
                            self.view_state.page_index < last_page,
                            egui::Button::new("⏭"),
                        )
                        .on_hover_text("Last page")
                        .clicked()
                    {
                        self.view_state.navigate_to(last_page, 0.0);
                    }

                    if !outline.is_empty() {
                        ui.separator();
                        egui::ComboBox::from_id_salt("press_bed_outline")
                            .selected_text(current_outline)
                            .width(170.0)
                            .show_ui(ui, |ui| {
                                for item in &outline {
                                    let indent = "  ".repeat(item.level.saturating_sub(1));
                                    if ui
                                        .selectable_label(false, format!("{indent}{}", item.title))
                                        .clicked()
                                    {
                                        outline_jump = Some((
                                            item.page_index,
                                            item.top_fraction.unwrap_or(0.0),
                                        ));
                                        ui.close();
                                    }
                                }
                            });
                    }

                    extra_toolbar(ui, &mut self.view_state);

                    ui.separator();
                    if ui.small_button("−").on_hover_text("Zoom out").clicked() {
                        let next = (self.resolved_zoom / ZOOM_STEP).clamp(MIN_ZOOM, MAX_ZOOM);
                        zoom_factor *= next / self.resolved_zoom.max(0.01);
                        self.view_state.zoom_mode = ZoomMode::Percent(next * 100.0);
                    }
                    ui.label(
                        egui::RichText::new(format!("{:.0}%", self.resolved_zoom * 100.0))
                            .monospace()
                            .color(NEWSPRINT),
                    );
                    if ui.small_button("+").on_hover_text("Zoom in").clicked() {
                        let next = (self.resolved_zoom * ZOOM_STEP).clamp(MIN_ZOOM, MAX_ZOOM);
                        zoom_factor *= next / self.resolved_zoom.max(0.01);
                        self.view_state.zoom_mode = ZoomMode::Percent(next * 100.0);
                    }
                    let fit_page = self.view_state.zoom_mode == ZoomMode::FitPage;
                    if ui.selectable_label(fit_page, "Fit Sheet").clicked() {
                        self.view_state.zoom_mode = ZoomMode::FitPage;
                    }
                    let fit_width = self.view_state.zoom_mode == ZoomMode::FitWidth;
                    if ui.selectable_label(fit_width, "Fit Width").clicked() {
                        self.view_state.zoom_mode = ZoomMode::FitWidth;
                    }
                    let actual = self.view_state.zoom_mode == ZoomMode::ActualSize;
                    if ui.selectable_label(actual, "100%").clicked() {
                        self.view_state.zoom_mode = ZoomMode::ActualSize;
                    }

                    if self.pending.is_some() {
                        ui.separator();
                        ui.label(
                            egui::RichText::new("⟳ Updating proof…")
                                .color(crate::theme::BRASS)
                                .small(),
                        );
                    }
                });
            });

        if let Some((page_idx, top)) = outline_jump {
            self.view_state.navigate_to(page_idx, top);
        }

        let viewport = ui.available_rect_before_wrap();
        let pad_viewport = (viewport.size() - vec2(28.0, 28.0)).max(vec2(64.0, 64.0));
        let (pw, ph) = self.doc.page_size(self.view_state.page_index);
        let page_size = vec2(pw.max(1.0), ph.max(1.0));

        // Ctrl/Cmd + wheel zoom
        let scroll_zoom = ui.input(|i| {
            if viewport.contains(i.pointer.hover_pos().unwrap_or(Pos2::ZERO)) {
                i.zoom_delta()
            } else {
                1.0
            }
        });
        if (scroll_zoom - 1.0).abs() > 0.001 {
            let next = (self.resolved_zoom * scroll_zoom).clamp(MIN_ZOOM, MAX_ZOOM);
            zoom_factor *= next / self.resolved_zoom.max(0.01);
            self.view_state.zoom_mode = ZoomMode::Percent(next * 100.0);
        }

        self.resolved_zoom = match self.view_state.zoom_mode {
            ZoomMode::ActualSize => 1.0,
            ZoomMode::FitWidth => (pad_viewport.x / page_size.x).clamp(MIN_ZOOM, MAX_ZOOM),
            ZoomMode::FitPage => (pad_viewport.x / page_size.x)
                .min(pad_viewport.y / page_size.y)
                .clamp(MIN_ZOOM, MAX_ZOOM),
            ZoomMode::Percent(pct) => (pct / 100.0).clamp(MIN_ZOOM, MAX_ZOOM),
        };

        let ppp = ui.ctx().pixels_per_point();
        let target_scale =
            (((self.resolved_zoom * ppp).clamp(MIN_RENDER_SCALE, MAX_RENDER_SCALE)) * 2.0).round()
                / 2.0;
        self.last_render_scale = target_scale;
        let quant_scale = (target_scale * 100.0).round() as u32;
        let req_tuple = (self.doc.doc_id, self.view_state.page_index, quant_scale);
        let has_exact_bmp = self
            .doc
            .page_bitmap(self.view_state.page_index)
            .is_some_and(|(_, s)| (s - target_scale).abs() <= 0.05);
        if !has_exact_bmp && self.requested != Some(req_tuple) {
            self.requested = Some(req_tuple);
            emit(ViewerCommand::RenderPage {
                doc_id: self.doc.doc_id,
                page_index: self.view_state.page_index,
                render_scale: target_scale,
            });
        }

        if let Some((bmp, bmp_scale)) = self.doc.page_bitmap(self.view_state.page_index)
            && (self.texture.is_none()
                || self.texture_doc != self.doc.doc_id
                || self.texture_page != self.view_state.page_index
                || (self.texture_scale - bmp_scale).abs() > 0.01)
        {
            let size = [bmp.width() as usize, bmp.height() as usize];
            let img = egui::ColorImage::from_rgba_unmultiplied(size, bmp.as_raw());
            self.texture = Some(ui.ctx().load_texture(
                "pj_proof_page",
                img,
                egui::TextureOptions::LINEAR,
            ));
            self.texture_doc = self.doc.doc_id;
            self.texture_page = self.view_state.page_index;
            self.texture_scale = bmp_scale;
        }

        let display = page_size * self.resolved_zoom;
        if self.last_page != Some(self.view_state.page_index) {
            self.restore_anchor = true;
            self.last_page = Some(self.view_state.page_index);
        }

        let forced_offset = if self.restore_anchor {
            let target = vec2(
                display.x * self.view_state.viewport_anchor.x - viewport.width() * 0.5,
                display.y * self.view_state.viewport_anchor.y,
            );
            let max_off = (display - viewport.size()).max(Vec2::ZERO);
            Some(target.max(Vec2::ZERO).min(max_off))
        } else if (zoom_factor - 1.0).abs() > f32::EPSILON {
            let anchor = ui
                .input(|i| i.pointer.hover_pos())
                .filter(|p| viewport.contains(*p))
                .unwrap_or_else(|| viewport.center());
            let target =
                self.scroll_offset * zoom_factor + (anchor - viewport.min) * (zoom_factor - 1.0);
            let max_off = (display - viewport.size()).max(Vec2::ZERO);
            Some(target.max(Vec2::ZERO).min(max_off))
        } else {
            None
        };

        let mut scroll = egui::ScrollArea::both()
            .id_salt("pj_press_bed_scroll")
            .auto_shrink([false; 2]);
        if let Some(off) = forced_offset {
            scroll = scroll.scroll_offset(off);
        }

        let current_page = self.view_state.page_index;
        let tex_id = self.texture.as_ref().map(egui::TextureHandle::id);
        let mut is_panning = self.panning;

        let out = scroll.show(ui, |ui| {
            let content_size = (display + vec2(28.0, 28.0)).max(viewport.size());
            let (content_rect, _) = ui.allocate_exact_size(content_size, Sense::hover());
            let pad = ((content_size - display) * 0.5).max(Vec2::ZERO);
            let page_rect = Rect::from_min_size(content_rect.min + pad, display);

            if let Some(tex_id) = tex_id {
                ui.painter().image(
                    tex_id,
                    page_rect,
                    Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            } else {
                ui.painter()
                    .rect_filled(page_rect, 2.0, Color32::from_rgb(36, 34, 28));
            }
            ui.painter().rect_stroke(
                page_rect,
                0.0,
                Stroke::new(1.0_f32, HAIRLINE),
                StrokeKind::Outside,
            );

            if let Some(paint_overlay) = overlay.as_mut() {
                paint_overlay(
                    ui.painter(),
                    page_rect,
                    (page_size.x, page_size.y),
                    current_page,
                );
            }

            let resp = ui.interact(
                page_rect,
                ui.scope_id().with("press_bed_drag"),
                Sense::click_and_drag(),
            );
            let drag_down = ui.input(|i| i.pointer.middle_down() || i.pointer.primary_down());
            if drag_down && (is_panning || resp.dragged()) {
                is_panning = true;
                ui.scroll_with_delta_animation(
                    ui.input(|i| i.pointer.delta()),
                    egui::style::ScrollAnimation::none(),
                );
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else {
                is_panning = false;
            }
        });

        self.panning = is_panning;
        self.scroll_offset = out.state.clamped_offset();
        self.restore_anchor = false;
        if display.x > 0.0 && display.y > 0.0 {
            self.view_state.viewport_anchor = NormalizedPagePoint {
                x: ((self.scroll_offset.x + viewport.width() * 0.5) / display.x).clamp(0.0, 1.0),
                y: (self.scroll_offset.y / display.y).clamp(0.0, 1.0),
            };
        }
    }
}

/// Render the central Press Bed preview pane with a printer's slug bar,
/// optional extra viewer toolbar controls, optional screen-only vector overlay
/// callback, and a blank-sheet invitation when empty.
pub fn show_press_bed(
    ui: &mut egui::Ui,
    viewer: &mut Option<ViewerState>,
    emit: impl FnMut(ViewerCommand),
    slug: Option<&str>,
    extra_toolbar: impl FnOnce(&mut egui::Ui, &mut ViewState),
    overlay: Option<OverlayPainter<'_>>,
    placeholder: impl FnOnce(&mut egui::Ui),
) {
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(INK_DEEP))
        .show(ui, |ui| {
            if let Some(state) = viewer.as_mut() {
                if let Some(text) = slug {
                    proof_slug(ui, text);
                }
                state.show(ui, emit, extra_toolbar, overlay);
            } else {
                let sheet = blank_sheet_rect(ui.max_rect());
                ui.painter()
                    .rect_filled(sheet, 2.0, Color32::from_rgb(30, 28, 21));
                ui.painter().rect_stroke(
                    sheet,
                    2.0,
                    Stroke::new(1.0_f32, HAIRLINE),
                    StrokeKind::Inside,
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(sheet), |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(placeholder);
                    });
                });
            }
        });
}

pub fn proof_slug(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new()
        .fill(crate::theme::INK_DEEP)
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("▌").color(VERMILION));
                ui.label(egui::RichText::new(text).color(NEWSPRINT).monospace());
            });
        });
}

fn blank_sheet_rect(bed: Rect) -> Rect {
    let height = (bed.height() * 0.60).clamp(140.0, (bed.height() - 80.0).max(140.0));
    let width = (height * 8.5 / 11.0).min(bed.width() * 0.70);
    Rect::from_center_size(bed.center(), vec2(width, height))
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

    #[test]
    fn document_swap_promotes_only_after_target_page_arrives() {
        let mut viewer = ViewerState::new(DocumentId(1), metadata(10, &[]));
        viewer.view_state.navigate_to(8, 0.25);
        let bmp = Arc::new(image::RgbaImage::new(10, 10));
        viewer.set_rendered_page(DocumentId(1), 8, bmp.clone(), 1.0, (300.0, 600.0));
        viewer.begin_document(
            DocumentId(2),
            metadata(3, &[]),
            ViewerLoadPolicy::PreserveLogicalLocation,
        );
        assert_eq!(viewer.current_doc_id(), DocumentId(1));
        assert!(viewer.owns_document(DocumentId(2)));
        let old = viewer.set_rendered_page(DocumentId(2), 2, bmp, 1.0, (300.0, 600.0));
        assert_eq!(old, Some(DocumentId(1)));
        assert_eq!(viewer.current_doc_id(), DocumentId(2));
    }
}
