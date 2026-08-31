//! Typesetting mode: lay out a text file (Plaintext / Markdown / HTML) into a
//! typeset PDF, with a live preview. Desktop-only (Typst is a native dependency).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use pdf_async_runtime::{
    ArchiveStatus, AssetReport, Diagnostic, PdfCommand, Publication, PublicationEditPlan,
    SectionOverrides, SharedAssets, SharedOutline, StyleMode, TypesetCommand, TypesetTarget,
};
use pdf_typeset::{
    BreakPosition, Color, HAlign, ImportStats, InputFormat, PageBreakRule, TableBorder,
    TypesetConfig, TypesetInput, available_font_families,
};
use pdf_units::Orientation;

mod structure;

use super::ViewerState;
use crate::ui_components::{
    STANDARD_PAPER_SIZES, enum_combo, enum_selector, form, form_row, form_row_info, num_field,
    section, section_heading,
};

pub use pj_project::TypesettingWorkspace;

#[derive(Debug, Clone)]
pub struct FocusedPreview {
    pub focus: pj_document::StructureId,
    pub title: String,
    pub page_count: usize,
}

/// A document imported from a URL / arXiv id / file. Raw content is retained in
/// memory and embedded by explicit portable project saves, but is deliberately
/// omitted from eframe's automatic settings persistence.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ImportSession {
    /// What the user imported (URL / arXiv id / path) — shown and re-importable.
    pub source: String,
    /// The fetched raw payload (HTML or Markdown per [`ImportSession::kind`]),
    /// re-converted on restore.
    #[serde(alias = "html", skip_serializing)]
    pub payload: Arc<String>,
    /// Which importer the payload feeds. Defaults to HTML so pre-`kind` saves
    /// (all of which were URL/arXiv HTML imports) restore correctly.
    #[serde(default = "default_import_kind")]
    pub kind: InputFormat,
    /// Assets fetched during conversion, keyed by `<img src>` (base64 in the save).
    #[serde(
        deserialize_with = "pj_project::deserialize_legacy_assets",
        skip_serializing
    )]
    pub raw_assets: SharedAssets,
    /// Per-section hide / page-break overrides, keyed by stable section id —
    /// persisted, and re-applied after the offline re-conversion on restore.
    pub overrides: SectionOverrides,
    /// What the asset pipeline did at import time (source archive, figure
    /// upgrades) — persisted so the status row survives a restore.
    pub asset_report: Option<AssetReport>,
    /// In-memory converted artifact (Typst body + assets + stats); not persisted.
    #[serde(skip)]
    pub converted: Option<ConvertedImport>,
    /// Set once a reconvert has been requested on restore, so it isn't re-sent
    /// every frame while the worker is busy.
    #[serde(skip)]
    pub reconvert_requested: bool,
}

/// Back-compat default for [`ImportSession::kind`]: saves written before the
/// field existed were all HTML (URL/arXiv) imports.
fn default_import_kind() -> InputFormat {
    InputFormat::Html
}

/// The converted, ready-to-compile form of an import, cached in memory. `Arc`s
/// let recompile commands share the body/assets without copying.
#[derive(Clone)]
pub struct ConvertedImport {
    pub body: Arc<String>,
    pub assets: SharedAssets,
    pub outline: SharedOutline,
    pub title: Option<String>,
    pub stats: ImportStats,
    /// Conversion-affecting settings used to build this artifact.
    pub conversion: pdf_async_runtime::ConversionOptions,
}

/// Source-neutral publication session used by EPUB now and future importers.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PublicationSession {
    pub source: String,
    pub style_mode: StyleMode,
    pub experimental_fixed_layout: bool,
    pub overrides: SectionOverrides,
    pub diagnostics: Vec<Diagnostic>,
    pub fallback_findings: Vec<pj_document::FallbackFinding>,
    pub accepted_fallbacks: Vec<String>,
    /// Original package bytes, embedded by explicit v4 saves only.
    #[serde(skip_serializing)]
    pub source_bytes: Arc<Vec<u8>>,
    #[serde(skip)]
    pub publication: Option<Arc<Publication>>,
}

/// UI state for the typesetting mode.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TypesettingState {
    pub source_path: Option<PathBuf>,
    /// Document content (re-loaded from `source_path`; not persisted).
    #[serde(skip)]
    pub source_text: String,
    pub format: InputFormat,
    pub config: TypesetConfig,
    /// Explicit `.pjproj` saves embed imports by default; auto-restore never does.
    pub include_imported_sources: bool,
    /// Non-destructive structure changes shared by every source and renderer.
    pub edit_plan: PublicationEditPlan,
    /// Freely switchable task workspace; this is UI state, not document order.
    pub workspace: TypesettingWorkspace,
    pub preview_visible: bool,
    pub structure_inspector_open: bool,

    /// An imported document, when the source is a fetched URL/arXiv/HTML rather
    /// than the editable text above. Persisted (raw HTML + assets) so it restores
    /// offline.
    pub import: Option<ImportSession>,
    /// Shared publication pipeline session (currently EPUB).
    pub publication: Option<PublicationSession>,
    /// The URL / arXiv id / path typed into the import field (not persisted).
    #[serde(skip)]
    pub import_input: String,
    /// True while an import fetch/convert is in flight.
    #[serde(skip)]
    pub importing: bool,
    /// The last import error, shown beneath the import field.
    #[serde(skip)]
    pub import_error: Option<String>,

    /// Installed font families, for the font pickers (re-enumerated; not persisted).
    #[serde(skip)]
    pub available_fonts: Vec<String>,

    /// Which heading level (1..=6) the headings section is currently editing.
    #[serde(skip)]
    pub heading_edit_level: u8,

    #[serde(skip)]
    pub preview_viewer: Option<ViewerState>,
    #[serde(skip)]
    pub needs_regeneration: bool,
    #[serde(skip)]
    pub preview_page_count: usize,
    #[serde(skip)]
    pub publication_request_id: u64,
    #[serde(skip)]
    pub structure_suggestions: Vec<pj_document::StructureSuggestion>,
    #[serde(skip)]
    pub selected_structure: Option<pj_document::StructureId>,
    #[serde(skip)]
    pub edit_undo: Vec<PublicationEditPlan>,
    #[serde(skip)]
    pub edit_redo: Vec<PublicationEditPlan>,
    #[serde(skip)]
    pub(crate) preview_fingerprint: u64,
    #[serde(skip)]
    pub(crate) preview_due: Option<Instant>,
    #[serde(skip)]
    pub preview_rendering: bool,
    #[serde(skip)]
    pub preview_rendered_revision: u64,
    #[serde(skip)]
    pub preview_anchors: Vec<pj_document::AnchorPlacement>,
    #[serde(skip)]
    pub preview_page_labels: Vec<pj_document::PageLabel>,
    #[serde(skip)]
    pub focus_preview_request_id: u64,
    #[serde(skip)]
    pub focus_preview_rendering: bool,
    #[serde(skip)]
    pub focused_preview: Option<FocusedPreview>,
    #[serde(skip)]
    pub focus_preview_error: Option<String>,
    #[serde(skip)]
    pub last_full_preview_pdf: Option<Vec<u8>>,
    #[serde(skip)]
    pub last_full_preview_context: Option<pdf_async_runtime::JobContext>,
    #[serde(skip)]
    pub last_full_preview_page_count: usize,
    #[serde(skip)]
    pub pending_preview_page: Option<usize>,
    #[serde(skip)]
    pub whole_book_preview_page: usize,
}

impl Default for TypesettingState {
    fn default() -> Self {
        Self::with_fonts(available_font_families())
    }
}

impl TypesettingState {
    pub(crate) fn with_fonts(available_fonts: Vec<String>) -> Self {
        Self {
            source_path: None,
            source_text: String::new(),
            format: InputFormat::Markdown,
            config: TypesetConfig::default(),
            include_imported_sources: true,
            edit_plan: PublicationEditPlan::default(),
            workspace: TypesettingWorkspace::Source,
            preview_visible: true,
            structure_inspector_open: false,
            import: None,
            publication: None,
            import_input: String::new(),
            importing: false,
            import_error: None,
            available_fonts,
            heading_edit_level: 1,
            preview_viewer: None,
            needs_regeneration: false,
            preview_page_count: 0,
            publication_request_id: 0,
            structure_suggestions: Vec::new(),
            selected_structure: None,
            edit_undo: Vec::new(),
            edit_redo: Vec::new(),
            preview_fingerprint: 0,
            preview_due: None,
            preview_rendering: false,
            preview_rendered_revision: 0,
            preview_anchors: Vec::new(),
            preview_page_labels: Vec::new(),
            focus_preview_request_id: 0,
            focus_preview_rendering: false,
            focused_preview: None,
            focus_preview_error: None,
            last_full_preview_pdf: None,
            last_full_preview_context: None,
            last_full_preview_page_count: 0,
            pending_preview_page: None,
            whole_book_preview_page: 0,
        }
    }
}

impl TypesettingState {
    fn to_input(&self) -> TypesetInput {
        TypesetInput {
            text: self.source_text.clone(),
            format: self.format,
        }
    }

    /// Prompt for a source file and load it. Shared by the "Open..." button and
    /// the Cmd+O shortcut.
    pub fn open_file_dialog(&mut self, command_tx: &pdf_async_runtime::CommandSender) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Editable text", &["txt", "text"])
            .pick_file()
        {
            self.load_source_file(path, command_tx);
        }
    }

    pub fn import_file_dialog(&mut self, command_tx: &pdf_async_runtime::CommandSender) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "Documents",
                &[
                    "md", "markdown", "mdown", "mkd", "html", "htm", "xhtml", "epub",
                ],
            )
            .pick_file()
        {
            self.load_source_file(path, command_tx);
        }
    }

    /// Load a source file by extension. Markdown/HTML documents are *imported*
    /// (read-only, with resolved images and the Structure rail), exactly like a
    /// URL/arXiv import; plain text stays editable. Shared by the Open dialog, the
    /// Open button, and drag-and-drop.
    pub fn load_source_file(
        &mut self,
        path: PathBuf,
        command_tx: &pdf_async_runtime::CommandSender,
    ) {
        let fmt = path
            .extension()
            .and_then(|e| e.to_str())
            .and_then(InputFormat::from_extension);
        self.prepare_for_new_source();
        match fmt {
            Some(InputFormat::Epub) => {
                self.source_text.clear();
                self.source_path = Some(path.clone());
                self.import = None;
                self.importing = true;
                self.import_error = None;
                let _ = command_tx.send(PdfCommand::Typeset(TypesetCommand::Import {
                    request_id: self.publication_request_id,
                    source: path.to_string_lossy().into_owned(),
                    source_bytes: None,
                    config: self.config.clone(),
                    style_mode: StyleMode::Publisher,
                    experimental_fixed_layout: false,
                }));
            }
            Some(InputFormat::Markdown | InputFormat::Html) => {
                // Route through the import pipeline. Clearing the editable buffer
                // stops `maybe_regenerate` from firing a stale text preview while
                // the import is in flight.
                self.source_text.clear();
                self.source_path = Some(path.clone());
                self.importing = true;
                self.import_error = None;
                let _ = command_tx.send(PdfCommand::TypesetImport {
                    source: path.to_string_lossy().into_owned(),
                    config: self.config.clone(),
                });
            }
            _ => {
                self.format = fmt.unwrap_or(InputFormat::Plaintext);
                self.source_path = Some(path.clone());
                self.importing = true;
                self.import_error = None;
                if command_tx
                    .send(PdfCommand::TypesetLoadEditable { path })
                    .is_err()
                {
                    self.importing = false;
                    self.import_error = Some("Text import worker is unavailable".into());
                }
            }
        }
    }

    /// Reset document-specific state before replacing the current source.
    /// Layout-only rerenders deliberately do not call this, so they retain the
    /// reader's page and anchor; a genuinely new document starts at its cover.
    fn prepare_for_new_source(&mut self) {
        // Advance both lanes before clearing their state. Results already in
        // flight now carry older revisions and cannot revive the prior source.
        self.publication_request_id = self.publication_request_id.wrapping_add(1);
        self.focus_preview_request_id = self.focus_preview_request_id.wrapping_add(1);
        self.publication = None;
        self.import = None;
        self.source_text.clear();
        self.source_path = None;
        self.edit_plan = PublicationEditPlan::default();
        self.structure_suggestions.clear();
        self.selected_structure = None;
        self.edit_undo.clear();
        self.edit_redo.clear();
        self.focused_preview = None;
        self.focus_preview_rendering = false;
        self.focus_preview_error = None;
        self.last_full_preview_pdf = None;
        self.last_full_preview_context = None;
        self.last_full_preview_page_count = 0;
        self.preview_page_count = 0;
        self.preview_rendering = false;
        self.preview_due = None;
        self.needs_regeneration = false;
        self.whole_book_preview_page = 0;
        self.pending_preview_page = Some(0);
        self.preview_anchors.clear();
        self.preview_page_labels.clear();
    }
}

pub fn show_typesetting(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    show_job_ticket(ui, state);
    show_workspace_tabs(ui, state);
    ui.separator();

    let available_width = ui.available_width();
    let narrow = available_width < 800.0;
    let wide = available_width >= 1280.0;
    if narrow {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut state.preview_visible, false, "Workspace");
            ui.selectable_value(&mut state.preview_visible, true, "Preview");
        });
        ui.separator();
        if state.preview_visible {
            show_typeset_preview(ui, state, command_tx);
        } else {
            egui::ScrollArea::vertical()
                .id_salt("typesetting-workspace-narrow-scroll")
                .show(ui, |ui| {
                    show_active_workspace(ui, state, command_tx, true, true);
                });
        }
    } else {
        egui::Panel::left("typesetting_workspace")
            .resizable(true)
            .default_size(370.0)
            .min_size(300.0)
            .max_size(540.0)
            .show_inside(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("typesetting-workspace-scroll")
                    .show(ui, |ui| {
                        show_active_workspace(
                            ui,
                            state,
                            command_tx,
                            ui.available_width() < 380.0,
                            !wide,
                        );
                    });
            });
        if wide
            && state.workspace == TypesettingWorkspace::Structure
            && state.structure_inspector_open
            && structure::has_inspectable_selection(state)
        {
            egui::Panel::right("typesetting_structure_inspector")
                .resizable(true)
                .default_size(280.0)
                .min_size(220.0)
                .max_size(420.0)
                .show_inside(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("typesetting-structure-inspector-scroll")
                        .show(ui, |ui| {
                            structure::show_inspector(ui, state, command_tx);
                        });
                });
        }
        show_typeset_preview(ui, state, command_tx);
    }

    maybe_regenerate(ui.ctx(), state, command_tx);
}

fn show_job_ticket(ui: &mut egui::Ui, state: &mut TypesettingState) {
    let publication = state
        .publication
        .as_ref()
        .and_then(|session| session.publication.as_deref());
    let title = publication
        .and_then(|publication| publication.metadata.title.as_deref())
        .filter(|title| !title.trim().is_empty())
        .or_else(|| {
            (!state.config.doc_title.trim().is_empty()).then_some(state.config.doc_title.as_str())
        })
        .or_else(|| {
            state
                .source_path
                .as_ref()
                .and_then(|path| path.file_stem())
                .and_then(|name| name.to_str())
        })
        .unwrap_or("Untitled publication");
    let warning_count = state.publication.as_ref().map_or(0, |session| {
        session
            .diagnostics
            .iter()
            .filter(|item| item.severity == pj_document::Severity::Warning)
            .count()
    });
    let error_count = state.publication.as_ref().map_or(0, |session| {
        session
            .diagnostics
            .iter()
            .filter(|item| item.severity == pj_document::Severity::Error)
            .count()
    });
    ui.horizontal_wrapped(|ui| {
        ui.heading(title);
        if let Some(publication) = publication {
            let layout = if publication.is_mixed_layout() {
                "Mixed layout"
            } else if publication
                .reading_order
                .iter()
                .any(|item| item.layout == pj_document::LayoutIntent::Fixed)
            {
                "Fixed layout"
            } else {
                "Reflowable"
            };
            ui.label(egui::RichText::new(layout).monospace().weak());
            ui.label(
                egui::RichText::new(format!("{} spine item(s)", publication.reading_order.len()))
                    .monospace()
                    .weak(),
            );
        }
        let preview_state = if error_count > 0 {
            "Blocked"
        } else if state.preview_rendering {
            "Updating…"
        } else if state.needs_regeneration {
            "Out of date"
        } else {
            "Current"
        };
        ui.label(egui::RichText::new(preview_state).strong());
        if state.preview_page_count > 0 {
            ui.label(format!("{} pages", state.preview_page_count));
        }
        if warning_count > 0 {
            ui.label(format!("{warning_count} warning(s)"));
        }
    });
    if let Some(session) = state.publication.as_mut() {
        let retypeset_available = session.publication.as_ref().is_none_or(|publication| {
            publication
                .reading_order
                .iter()
                .all(|item| item.layout == pj_document::LayoutIntent::Reflowable)
        });
        if !retypeset_available && session.style_mode == StyleMode::Retypeset {
            session.style_mode = StyleMode::Publisher;
            state.needs_regeneration = true;
        }
        let before = session.style_mode;
        if retypeset_available {
            egui::ComboBox::from_id_salt("typesetting-style-mode")
                .selected_text(match session.style_mode {
                    StyleMode::Publisher => "Publisher styling",
                    StyleMode::Retypeset => "Retypeset",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut session.style_mode,
                        StyleMode::Publisher,
                        "Publisher styling",
                    );
                    ui.selectable_value(&mut session.style_mode, StyleMode::Retypeset, "Retypeset");
                });
        } else {
            ui.label("Publisher styling").on_hover_text(
                "This publication contains fixed-layout content. Retypeset is unavailable because fixed pages must not be silently converted into flowing text.",
            );
        }
        if before != session.style_mode {
            state.needs_regeneration = true;
        }
    }
}

fn show_workspace_tabs(ui: &mut egui::Ui, state: &mut TypesettingState) {
    ui.horizontal(|ui| {
        for (workspace, label) in [
            (TypesettingWorkspace::Source, "Source"),
            (TypesettingWorkspace::Structure, "Structure"),
            (TypesettingWorkspace::Style, "Style"),
            (TypesettingWorkspace::Output, "Output"),
        ] {
            ui.selectable_value(&mut state.workspace, workspace, label);
        }
    });
}

fn show_active_workspace(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
    compact: bool,
    inline_inspector: bool,
) {
    match state.workspace {
        TypesettingWorkspace::Source => {
            ui.heading("Source");
            source_section(ui, state, command_tx);
        }
        TypesettingWorkspace::Structure => {
            structure::show(ui, state, command_tx, compact, inline_inspector);
        }
        TypesettingWorkspace::Style => {
            ui.heading("Style");
            page_section(ui, state);
            margins_section(ui, state);
            let publisher = state
                .publication
                .as_ref()
                .is_some_and(|session| session.style_mode == StyleMode::Publisher);
            if publisher {
                ui.label(egui::RichText::new("Publisher styling preserves the source typography. Print Junk controls trim, margins, and page placement.").small().weak());
            } else {
                fonts_section(ui, state);
                headings_section(ui, state);
                spacing_section(ui, state);
                tables_section(ui, state);
                page_breaks_section(ui, state);
                document_section(ui, state);
            }
        }
        TypesettingWorkspace::Output => {
            ui.heading("Output");
            output_summary(ui, state);
            actions_section(ui, state, command_tx);
        }
    }
}

fn output_summary(ui: &mut egui::Ui, state: &TypesettingState) {
    let (page_width_mm, page_height_mm) = state
        .config
        .page_size
        .dimensions_with_orientation(state.config.orientation);
    ui.label(format!(
        "Preview: {} physical page(s)",
        state.preview_page_count
    ));
    ui.label(format!(
        "Trim: {:.1} × {:.1} mm · inner/outer margins {:.1}/{:.1} mm",
        page_width_mm, page_height_mm, state.config.margin_inner_mm, state.config.margin_outer_mm,
    ));
    let recto_starts = state
        .edit_plan
        .operations
        .iter()
        .filter(|edit| {
            matches!(
                edit,
                pj_document::PublicationEdit::SetPageStart {
                    value: Some(pj_document::PageStart::Recto),
                    ..
                }
            )
        })
        .count();
    if recto_starts > 0 {
        ui.label(format!("{recto_starts} explicit recto chapter start(s)"));
    }
    if let Some(session) = &state.publication {
        if session.diagnostics.is_empty() {
            ui.label("Preflight: no issues reported");
        }
        for diagnostic in &session.diagnostics {
            let prefix = match diagnostic.severity {
                pj_document::Severity::Info => "Info",
                pj_document::Severity::Warning => "Warning",
                pj_document::Severity::Error => "Blocked",
            };
            ui.label(format!("{prefix}: {}", diagnostic.message));
        }
    }
}

fn show_typeset_preview(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    let page_count = state.preview_page_count;
    let has_content = !state.source_text.trim().is_empty()
        || state.import.is_some()
        || state.publication.is_some();
    if let Some(focus) = &state.focused_preview {
        let status = if state.focus_preview_rendering {
            "rendering…".to_owned()
        } else {
            format!("{} local page(s)", focus.page_count)
        };
        let title = focus.title.clone();
        let focus_id = focus.focus.0.clone();
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(format!("SOURCE PROOF · {title} · {status}"))
                    .monospace()
                    .strong(),
            )
            .on_hover_text(format!(
                "Local proof for {focus_id}; page numbers are not final book folios"
            ));
            if ui
                .add_enabled(
                    state.last_full_preview_pdf.is_some(),
                    egui::Button::new("Return to whole book"),
                )
                .clicked()
            {
                restore_whole_book_preview(state, command_tx, state.whole_book_preview_page);
            }
        });
    }
    let overlay = state.focused_preview.as_ref().map_or_else(
        || {
            (page_count > 0).then(|| {
                if state.preview_rendering {
                    format!("Book proof: {page_count} page(s) · updating…")
                } else {
                    format!("Book proof: {page_count} page(s)")
                }
            })
        },
        |focus| {
            (focus.page_count > 0)
                .then(|| format!("Source-local proof: {} page(s)", focus.page_count))
        },
    );
    super::preview::show_preview_pane(ui, &mut state.preview_viewer, command_tx, overlay, |ui| {
        if has_content {
            ui.heading("Preparing preview");
            ui.label("The last valid proof stays visible while updates render");
        } else {
            ui.heading("No document");
            ui.label("Open editable text or import a document in Source");
        }
    });
}

fn restore_whole_book_preview(
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
    page_index: usize,
) -> bool {
    let Some(pdf_bytes) = state.last_full_preview_pdf.clone() else {
        return false;
    };
    let Some(context) = state.last_full_preview_context else {
        return false;
    };
    // Leaving a local proof is a revision transition. Any local render already
    // in flight must not be allowed to replace the restored book afterward.
    state.focus_preview_request_id = state.focus_preview_request_id.wrapping_add(1);
    state.focused_preview = None;
    state.focus_preview_rendering = false;
    state.focus_preview_error = None;
    state.pending_preview_page = Some(page_index);
    let _ = command_tx.followup(
        context,
        PdfCommand::ViewerLoadBytes {
            pdf_bytes,
            page_count: state.last_full_preview_page_count,
        },
    );
    true
}

// =============================================================================
// Sections
// =============================================================================

fn source_section(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    section(ui, "ts_source_sec", "Source", true, |ui| {
        import_row(ui, state, command_tx);
        if state.publication.is_some() {
            publication_source(ui, state, command_tx);
        } else if state.import.is_some() {
            imported_source(ui, state, command_tx);
        } else {
            editable_source(ui, state, command_tx);
        }
        if state.import.is_some() || state.publication.is_some() || !state.source_text.is_empty() {
            ui.checkbox(
                &mut state.include_imported_sources,
                "Include imported sources, assets, and editable text in project files",
            )
            .on_hover_text(
                "Explicit .pjproj saves are portable by default. Automatic app restore stores references only.",
            );
            if !state.include_imported_sources {
                ui.colored_label(egui::Color32::from_rgb(210, 130, 45), "Reference-only saves omit editable buffers and imported payloads. Unsaved buffer changes cannot be restored from those files.");
            }
        }
    });
}

/// The "import a document" control: a URL/arXiv/path field plus a button, shared
/// by both the text and imported modes so an import can always be started.
fn import_row(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    ui.label("Import a document:");
    let mut go = false;
    ui.horizontal(|ui| {
        let field = ui.add(
            egui::TextEdit::singleline(&mut state.import_input)
                .desired_width(180.0)
                .hint_text("URL, arXiv id, or file"),
        );
        let ready = !state.import_input.trim().is_empty() && !state.importing;
        go = (field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && ready)
            || (ui.add_enabled(ready, egui::Button::new("Import")).clicked());
    });
    if ui
        .button("Import document…")
        .on_hover_text("Import Markdown, HTML/XHTML, or EPUB; required assets are included in explicit project files by default")
        .clicked()
    {
        state.import_file_dialog(command_tx);
    }
    if go {
        state.prepare_for_new_source();
        state.importing = true;
        state.import_error = None;
        let source = state.import_input.trim().to_string();
        if source.to_ascii_lowercase().ends_with(".epub") {
            let _ = command_tx.send(PdfCommand::Typeset(TypesetCommand::Import {
                request_id: state.publication_request_id,
                source,
                source_bytes: None,
                config: state.config.clone(),
                style_mode: StyleMode::Publisher,
                experimental_fixed_layout: false,
            }));
        } else {
            let _ = command_tx.send(PdfCommand::TypesetImport {
                source,
                config: state.config.clone(),
            });
        }
    }
    if state.importing {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label("Importing…");
        });
    }
    if let Some(err) = &state.import_error {
        ui.colored_label(egui::Color32::from_rgb(200, 60, 60), err);
    }
}

fn publication_source(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    let Some(session) = state.publication.as_mut() else {
        return;
    };
    ui.add_space(4.0);
    if let Some(publication) = &session.publication {
        if let Some(title) = &publication.metadata.title {
            ui.label(egui::RichText::new(title).strong());
        }
        let fixed = publication
            .reading_order
            .iter()
            .filter(|item| item.layout == pdf_async_runtime::PublicationLayoutIntent::Fixed)
            .count();
        let layout = if fixed == 0 {
            "reflowable"
        } else if fixed == publication.reading_order.len() {
            "fixed layout"
        } else {
            "mixed layout"
        };
        ui.label(
            egui::RichText::new(format!(
                "{} spine item(s), {layout}",
                publication.reading_order.len()
            ))
            .small()
            .weak(),
        );
        let image_count = publication
            .assets
            .iter()
            .filter(|asset| {
                asset
                    .media_type
                    .as_deref()
                    .is_some_and(|media_type| media_type.starts_with("image/"))
            })
            .count();
        ui.label(
            egui::RichText::new(format!(
                "{} packaged asset(s), {image_count} image(s)",
                publication.assets.len()
            ))
            .small()
            .weak(),
        );
    } else {
        ui.label(egui::RichText::new("Publication unavailable; reload the source").small());
    }

    ui.label(
        egui::RichText::new("Rendering mode is controlled by the job ticket above.")
            .small()
            .weak(),
    );
    if ui
        .checkbox(
            &mut session.experimental_fixed_layout,
            "Render complex fixed layout experimentally",
        )
        .on_hover_text(
            "Uses the HTML layout engine after preflight; browser-level fidelity is not guaranteed",
        )
        .changed()
    {
        state.needs_regeneration = true;
    }
    for diagnostic in &session.diagnostics {
        ui.colored_label(
            egui::Color32::from_rgb(220, 170, 80),
            egui::RichText::new(format!("{}: {}", diagnostic.code, diagnostic.message)).small(),
        );
    }

    let source = session.source.clone();
    let style_mode = session.style_mode;
    let experimental_fixed_layout = session.experimental_fixed_layout;
    let mut reload = false;
    let mut clear = false;
    ui.horizontal(|ui| {
        reload = ui.button("⟳ Reload").clicked();
        clear = ui.button("✖ Clear import").clicked();
    });
    if reload {
        state.importing = true;
        state.publication_request_id = state.publication_request_id.wrapping_add(1);
        let _ = command_tx.send(PdfCommand::Typeset(TypesetCommand::Import {
            request_id: state.publication_request_id,
            source,
            source_bytes: None,
            config: state.config.clone(),
            style_mode,
            experimental_fixed_layout,
        }));
    } else if clear {
        state.publication = None;
        state.preview_page_count = 0;
    }
}

/// Source UI when a document has been imported: a summary + stats, the asset
/// pipeline's status (with a retry for network failures), plus a button to
/// discard the import and return to editing text.
fn imported_source(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    let Some(import) = &state.import else { return };
    ui.add_space(4.0);
    let source = import.source.clone();
    if let Some(conv) = &import.converted {
        if let Some(title) = &conv.title {
            ui.label(egui::RichText::new(title).strong());
        }
        ui.label(
            egui::RichText::new(format!(
                "Imported from {source} — {}",
                import_stats_summary(&conv.stats)
            ))
            .small()
            .weak(),
        );
    } else {
        ui.label(
            egui::RichText::new(format!("Imported from {source} (preparing…)"))
                .small()
                .weak(),
        );
    }

    // A failed source-archive fetch (arXiv hi-res figures) offers a retry.
    let mut reimport = import
        .asset_report
        .as_ref()
        .is_some_and(|report| asset_status_row(ui, report));

    let mut clear = false;
    ui.horizontal(|ui| {
        reimport |= ui
            .button("⟳ Reload")
            .on_hover_text("Re-import from the source (picks up edits to the file)")
            .clicked();
        clear = ui.button("✖ Clear import").clicked();
    });

    // `import`'s borrow has ended; apply the chosen action.
    if reimport {
        state.importing = true;
        state.import_error = None;
        let _ = command_tx.send(PdfCommand::TypesetImport {
            source,
            config: state.config.clone(),
        });
    } else if clear {
        state.import = None;
        state.preview_page_count = 0;
    }
}

/// One-line import summary: math tiers (only when present), figures (with any
/// unresolved count), and citations (only when present).
fn import_stats_summary(s: &ImportStats) -> String {
    let mut parts = Vec::new();
    if s.math_native + s.math_image + s.math_raw > 0 {
        parts.push(format!(
            "math {} native/{} image/{} raw",
            s.math_native, s.math_image, s.math_raw
        ));
    }
    parts.push(if s.images_failed > 0 {
        format!("{} figures ({} unresolved)", s.images_ok, s.images_failed)
    } else {
        format!("{} figures", s.images_ok)
    });
    if s.citations > 0 {
        parts.push(format!("{} citations", s.citations));
    }
    parts.join(", ")
}

/// One-line status of the hi-res figure pipeline, with explanatory tooltips.
/// Returns `true` when the user asked to retry a failed source-archive fetch.
fn asset_status_row(ui: &mut egui::Ui, report: &AssetReport) -> bool {
    let mut retry = false;
    ui.horizontal(|ui| {
        match &report.archive {
            // Non-arXiv sources have no e-print archive — nothing to report.
            ArchiveStatus::NotApplicable => {}
            ArchiveStatus::Disabled => {
                ui.label(
                    egui::RichText::new("⛶ hi-res figures unavailable")
                        .small()
                        .weak(),
                )
                .on_hover_text(
                    "This build has no hi-res figure support \
                         (the hires-import feature was disabled).",
                );
            }
            ArchiveStatus::Fetched {
                files,
                vector_figures,
            } => {
                let (text, color) = if report.figures_upgraded > 0 {
                    (
                        format!(
                            "⛶ {} figure(s) at print resolution",
                            report.figures_upgraded
                        ),
                        egui::Color32::from_rgb(110, 190, 120),
                    )
                } else {
                    (
                        "⛶ no upgradable figures".to_string(),
                        ui.visuals().weak_text_color(),
                    )
                };
                ui.colored_label(color, egui::RichText::new(text).small())
                    .on_hover_text(format!(
                        "LaTeX source fetched ({files} files, {vector_figures} vector \
                         figure(s)); {} re-rasterized at print resolution.\n\
                         Figures that are bitmaps in the source (photos, screenshots) \
                         have no higher-resolution original to use.",
                        report.figures_upgraded
                    ));
            }
            ArchiveStatus::Failed(e) => {
                ui.colored_label(
                    egui::Color32::from_rgb(220, 170, 80),
                    egui::RichText::new("⛶ ⚠ figures at web resolution").small(),
                )
                .on_hover_text(format!(
                    "The LaTeX source couldn't be fetched, so vector figures keep \
                     the HTML's preview resolution:\n{e}"
                ));
                if ui
                    .small_button("⟳ Retry")
                    .on_hover_text("Re-import and try fetching the source archive again")
                    .clicked()
                {
                    retry = true;
                }
            }
        }
    });
    retry
}

/// Source UI for the editable text path: open a file, pick a format, edit text.
fn editable_source(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    ui.add_space(4.0);
    ui.label("Source document:");
    ui.horizontal(|ui| {
        let name = state
            .source_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or_else(|| "(untitled)".to_string(), |n| n.to_string_lossy().into());
        ui.label(name);
        if ui.button("Open editable text…").clicked() {
            state.open_file_dialog(command_tx);
        }
    });

    let formats = [
        (InputFormat::Markdown, "Markdown"),
        (InputFormat::Plaintext, "Plain text"),
        (InputFormat::Html, "HTML"),
    ];
    if enum_selector(ui, "ts_format", "Format:", &mut state.format, &formats) {
        state.needs_regeneration = true;
    }

    ui.add_space(4.0);
    ui.label("Content (editable):");
    let edited = ui
        .add(
            egui::TextEdit::multiline(&mut state.source_text)
                .desired_rows(6)
                .desired_width(f32::INFINITY)
                .code_editor(),
        )
        .changed();
    if edited {
        state.needs_regeneration = true;
    }
}

/// Send a fresh preview request if any setting changed this frame. Call once,
/// after all sections, so no section's change is missed. Routes to the import
/// recompile/reconvert path when a document is imported, else the text path.
fn maybe_regenerate(
    ctx: &egui::Context,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    use std::hash::{DefaultHasher, Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    serde_json::to_vec(&state.config)
        .unwrap_or_default()
        .hash(&mut hasher);
    state.source_text.hash(&mut hasher);
    state.edit_plan.revision.hash(&mut hasher);
    if let Some(session) = &state.publication {
        session.style_mode.hash(&mut hasher);
        session.experimental_fixed_layout.hash(&mut hasher);
    }
    let fingerprint = hasher.finish();
    if fingerprint != state.preview_fingerprint {
        state.preview_fingerprint = fingerprint;
        state.needs_regeneration = true;
        state.preview_due = Some(Instant::now() + Duration::from_millis(200));
    }
    if let Some(due) = state.preview_due {
        let now = Instant::now();
        if now < due {
            ctx.request_repaint_after(due.duration_since(now));
            return;
        }
        state.preview_due = None;
    }
    if state.needs_regeneration
        && let Some(session) = &state.publication
        && let Some(publication) = &session.publication
    {
        state.needs_regeneration = false;
        state.publication_request_id = state.publication_request_id.wrapping_add(1);
        state.preview_rendering = true;
        let _ = command_tx.send(PdfCommand::Typeset(TypesetCommand::Render {
            request_id: state.publication_request_id,
            accepted_fallbacks: session.accepted_fallbacks.clone(),
            publication: publication.clone(),
            edits: Arc::new(state.edit_plan.clone()),
            config: state.config.clone(),
            style_mode: session.style_mode,
            overrides: session.overrides.clone(),
            experimental_fixed_layout: session.experimental_fixed_layout,
            target: TypesetTarget::Preview,
        }));
    } else if let Some(import) = &mut state.import {
        match &import.converted {
            // Conversion options changed: rebuild from the cached raw source and
            // assets. Layout-only settings keep the cheap compile path.
            Some(conv) if state.needs_regeneration && conversion_changed(conv, &state.config) => {
                state.needs_regeneration = false;
                import.reconvert_requested = true;
                let _ = command_tx.send(PdfCommand::TypesetReconvert {
                    payload: import.payload.clone(),
                    kind: import.kind,
                    raw_assets: import.raw_assets.clone(),
                    overrides: import.overrides.clone(),
                    config: state.config.clone(),
                });
            }
            // Settings change with the converted artifact in hand: cheap recompile.
            Some(conv) if state.needs_regeneration => {
                state.needs_regeneration = false;
                let _ = command_tx.send(PdfCommand::TypesetCompileImported {
                    body: conv.body.clone(),
                    assets: conv.assets.clone(),
                    outline: conv.outline.clone(),
                    overrides: import.overrides.clone(),
                    config: state.config.clone(),
                });
            }
            // Restored from disk: re-convert the cached raw payload once (offline).
            None if !import.reconvert_requested => {
                import.reconvert_requested = true;
                state.needs_regeneration = false;
                let _ = command_tx.send(PdfCommand::TypesetReconvert {
                    payload: import.payload.clone(),
                    kind: import.kind,
                    raw_assets: import.raw_assets.clone(),
                    overrides: import.overrides.clone(),
                    config: state.config.clone(),
                });
            }
            _ => {}
        }
    } else if state.needs_regeneration && !state.source_text.trim().is_empty() {
        state.needs_regeneration = false;
        let _ = command_tx.send(PdfCommand::TypesetGeneratePreview {
            input: state.to_input(),
            config: state.config.clone(),
        });
    }
}

fn conversion_changed(converted: &ConvertedImport, config: &TypesetConfig) -> bool {
    converted.conversion != pdf_async_runtime::ConversionOptions::from_config(config)
}

fn page_section(ui: &mut egui::Ui, state: &mut TypesettingState) {
    let c = &mut state.config;
    let mut changed = false;
    let orientations = [
        (Orientation::Portrait, "Portrait"),
        (Orientation::Landscape, "Landscape"),
    ];
    section(ui, "ts_page_sec", "Page", true, |ui| {
        form(ui, "ts_page", |ui| {
            changed |= form_row(ui, "Page size", |ui| {
                enum_combo(ui, "ts_paper", &mut c.page_size, STANDARD_PAPER_SIZES)
            });
            changed |= form_row(ui, "Orientation", |ui| {
                enum_combo(ui, "ts_orientation", &mut c.orientation, &orientations)
            });
            changed |= form_row(ui, "Page numbers", |ui| {
                ui.checkbox(&mut c.page_numbers, "").changed()
            });
        });
    });
    if changed {
        state.needs_regeneration = true;
    }
}

fn margins_section(ui: &mut egui::Ui, state: &mut TypesettingState) {
    let m = &mut state.config;
    let mut changed = false;
    let mm = |ui: &mut egui::Ui, value: &mut f32| num_field(ui, value, 0.0..=80.0, " mm");
    section(ui, "ts_margins_sec", "Margins", true, |ui| {
        form(ui, "ts_margins", |ui| {
            changed |= form_row(ui, "Top", |ui| mm(ui, &mut m.margin_top_mm));
            changed |= form_row(ui, "Bottom", |ui| mm(ui, &mut m.margin_bottom_mm));
            changed |= form_row_info(ui, "Spine", "Inner margin, at the binding edge", |ui| {
                mm(ui, &mut m.margin_inner_mm)
            });
            changed |= form_row_info(
                ui,
                "Fore-edge",
                "Outer margin, at the front (cut) edge",
                |ui| mm(ui, &mut m.margin_outer_mm),
            );
        });
    });
    if changed {
        state.needs_regeneration = true;
    }
}

fn fonts_section(ui: &mut egui::Ui, state: &mut TypesettingState) {
    let mut changed = false;
    section(ui, "ts_body_sec", "Body text", true, |ui| {
        form(ui, "ts_body", |ui| {
            changed |= form_row(ui, "Font", |ui| {
                font_combo(
                    ui,
                    "ts_body_font",
                    &mut state.config.body_font.family,
                    &state.available_fonts,
                )
            });
            changed |= form_row(ui, "Size", |ui| {
                num_field(ui, &mut state.config.body_font.size_pt, 5.0..=32.0, " pt")
            });
            changed |= form_row(ui, "Color", |ui| {
                color_field(ui, &mut state.config.body_color)
            });
            changed |= form_row(ui, "Link color", |ui| {
                color_field(ui, &mut state.config.link_color)
            });
            changed |= form_row(ui, "Code color", |ui| {
                color_field(ui, &mut state.config.code_color)
            });
            changed |= form_row(ui, "Code bg", |ui| {
                optional_color_field(
                    ui,
                    &mut state.config.code_background,
                    Color::new(244, 244, 244),
                )
            });
        });
    });
    if changed {
        state.needs_regeneration = true;
    }
}

/// Per-level heading editor: pick a level, then edit its style. Only the
/// selected level's controls are shown to keep the panel compact.
fn headings_section(ui: &mut egui::Ui, state: &mut TypesettingState) {
    // Clamp first — a skipped/zeroed value on restore must not underflow below.
    state.heading_edit_level = state.heading_edit_level.clamp(1, 6);
    let mut changed = false;
    let aligns = [
        (HAlign::Left, "Left"),
        (HAlign::Center, "Center"),
        (HAlign::Right, "Right"),
    ];

    section(ui, "ts_heading_sec", "Headings", false, |ui| {
        ui.horizontal(|ui| {
            for lvl in 1..=6u8 {
                if ui
                    .selectable_label(state.heading_edit_level == lvl, format!("H{lvl}"))
                    .clicked()
                {
                    state.heading_edit_level = lvl;
                }
            }
        });
        ui.add_space(2.0);

        let lvl = state.heading_edit_level;
        let available = &state.available_fonts;
        let st = &mut state.config.heading_styles[usize::from(lvl - 1)];

        form(ui, "ts_heading", |ui| {
            changed |= form_row(ui, "Font", |ui| {
                font_combo(ui, "ts_heading_font", &mut st.family, available)
            });
            changed |= form_row(ui, "Size", |ui| {
                num_field(ui, &mut st.size_pt, 6.0..=72.0, " pt")
            });
            changed |= form_row(ui, "Style", |ui| {
                // One cell (see `optional_color_field`): two cells would add a
                // third grid column and trigger the combo width feedback loop.
                ui.horizontal(|ui| {
                    let mut c = ui.checkbox(&mut st.bold, "Bold").changed();
                    c |= ui.checkbox(&mut st.italic, "Italic").changed();
                    c
                })
                .inner
            });
            changed |= form_row(ui, "Color", |ui| color_field(ui, &mut st.color));
            changed |= form_row(ui, "Align", |ui| {
                enum_combo(ui, "ts_heading_align", &mut st.align, &aligns)
            });
            changed |= form_row(ui, "Space above", |ui| {
                num_field(ui, &mut st.space_above_mm, 0.0..=40.0, " mm")
            });
            changed |= form_row(ui, "Space below", |ui| {
                num_field(ui, &mut st.space_below_mm, 0.0..=40.0, " mm")
            });
            let starts = [
                (pdf_typeset::PageStart::Continue, "Continue"),
                (pdf_typeset::PageStart::Next, "Next page"),
                (pdf_typeset::PageStart::Recto, "Recto"),
                (pdf_typeset::PageStart::Verso, "Verso"),
            ];
            changed |= form_row_info(
                ui,
                "Page start",
                "Choose a physical leaf side for chapter openers",
                |ui| enum_combo(ui, "ts_heading_page_start", &mut st.page_start, &starts),
            );
        });
    });

    if changed {
        state.needs_regeneration = true;
    }
}

fn tables_section(ui: &mut egui::Ui, state: &mut TypesettingState) {
    let t = &mut state.config.table;
    let mut changed = false;
    let borders = [
        (TableBorder::All, "All"),
        (TableBorder::Horizontal, "Horizontal"),
        (TableBorder::None, "None"),
    ];

    section(ui, "ts_table_sec", "Tables", false, |ui| {
        form(ui, "ts_table", |ui| {
            changed |= form_row(ui, "Bold header", |ui| {
                ui.checkbox(&mut t.header_bold, "").changed()
            });
            changed |= form_row(ui, "Header fill", |ui| {
                optional_color_field(ui, &mut t.header_fill, Color::new(230, 230, 230))
            });
            changed |= form_row_info(ui, "Zebra", "Shade alternating rows", |ui| {
                optional_color_field(ui, &mut t.zebra_fill, Color::new(244, 244, 244))
            });
            changed |= form_row(ui, "Borders", |ui| {
                enum_combo(ui, "ts_table_border", &mut t.border, &borders)
            });
            changed |= form_row(ui, "Border width", |ui| {
                num_field(ui, &mut t.border_width_pt, 0.0..=3.0, " pt")
            });
            changed |= form_row(ui, "Border color", |ui| {
                color_field(ui, &mut t.border_color)
            });
            changed |= form_row(ui, "Cell padding", |ui| {
                num_field(ui, &mut t.cell_padding_mm, 0.0..=8.0, " mm")
            });
        });
    });

    if changed {
        state.needs_regeneration = true;
    }
}

fn document_section(ui: &mut egui::Ui, state: &mut TypesettingState) {
    let supports_smart = state
        .import
        .as_ref()
        .is_none_or(|session| session.kind == InputFormat::Markdown);
    let c = &mut state.config;
    let mut changed = false;

    section(ui, "ts_doc_sec", "Document & front matter", false, |ui| {
        form(ui, "ts_doc", |ui| {
            changed |= form_row(ui, "Title", |ui| text_field(ui, &mut c.doc_title, "(none)"));
            changed |= form_row(ui, "Author", |ui| text_field(ui, &mut c.doc_author, ""));
            changed |= form_row(ui, "Keywords", |ui| {
                text_field(ui, &mut c.doc_keywords, "comma, separated")
            });
            changed |= form_row_info(
                ui,
                "Language",
                "BCP-47 code; controls hyphenation and quotes",
                |ui| text_field(ui, &mut c.lang, "en"),
            );
            changed |= form_row(ui, "Contents", |ui| {
                ui.checkbox(&mut c.generate_toc, "").changed()
            });
            if c.generate_toc {
                changed |= form_row(ui, "TOC depth", |ui| {
                    num_field(ui, &mut c.toc_depth, 1..=6, "")
                });
            }
            if supports_smart {
                changed |= form_row_info(
                    ui,
                    "Smart quotes",
                    "Curly quotes and typographic dashes",
                    |ui| ui.checkbox(&mut c.smart_punctuation, "").changed(),
                );
            }
        });

        ui.add_space(2.0);
        ui.label(
            egui::RichText::new("A title page is added when a title is set.")
                .small()
                .weak(),
        );
    });

    if changed {
        state.needs_regeneration = true;
    }
}

/// Control-only single-line text field filling the row width, for a [`form_row`].
fn text_field(ui: &mut egui::Ui, value: &mut String, hint: &str) -> bool {
    ui.add(
        egui::TextEdit::singleline(value)
            .desired_width(ui.available_width())
            .hint_text(hint),
    )
    .changed()
}

/// Control-only sRGB color swatch (no label) for a [`form_row`] control.
fn color_field(ui: &mut egui::Ui, color: &mut Color) -> bool {
    let mut rgb = [color.r, color.g, color.b];
    if ui.color_edit_button_srgb(&mut rgb).changed() {
        *color = Color::new(rgb[0], rgb[1], rgb[2]);
        true
    } else {
        false
    }
}

/// Control-only optional color: an enable checkbox, plus a swatch when on.
/// `default` seeds the color when first enabled.
fn optional_color_field(ui: &mut egui::Ui, value: &mut Option<Color>, default: Color) -> bool {
    // Keep both widgets in a single horizontal so the enclosing `form` Grid sees
    // one cell — a second cell here would spill into a third grid column and make
    // sibling combos' `available_width()` feed back, growing the panel each frame.
    ui.horizontal(|ui| {
        let mut changed = false;
        let mut enabled = value.is_some();
        if ui.checkbox(&mut enabled, "").changed() {
            *value = enabled.then_some(default);
            changed = true;
        }
        if let Some(color) = value.as_mut() {
            changed |= color_field(ui, color);
        }
        changed
    })
    .inner
}

/// Control-only font-family combo (no label), filling the row width, with a
/// leading "(default)" entry that maps to an empty family.
fn font_combo(ui: &mut egui::Ui, id: &str, family: &mut String, available: &[String]) -> bool {
    let mut changed = false;
    let selected = if family.is_empty() {
        "(default)".to_string()
    } else {
        family.clone()
    };
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected)
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(family.is_empty(), "(default)")
                .clicked()
                && !family.is_empty()
            {
                family.clear();
                changed = true;
            }
            for fam in available {
                if ui.selectable_label(family == fam, fam).clicked() && family != fam {
                    family.clone_from(fam);
                    changed = true;
                }
            }
        });
    changed
}

fn spacing_section(ui: &mut egui::Ui, state: &mut TypesettingState) {
    let c = &mut state.config;
    let mut changed = false;
    section(ui, "ts_spacing_sec", "Spacing", true, |ui| {
        form(ui, "ts_spacing", |ui| {
            changed |= form_row(ui, "Line leading", |ui| {
                num_field(ui, &mut c.line_spacing_em, 0.0..=2.0, " em")
            });
            changed |= form_row(ui, "Paragraph gap", |ui| {
                num_field(ui, &mut c.paragraph_spacing_mm, 0.0..=20.0, " mm")
            });
            changed |= form_row_info(ui, "Indent", "First-line paragraph indent", |ui| {
                num_field(ui, &mut c.paragraph_indent_mm, 0.0..=30.0, " mm")
            });
            changed |= form_row(ui, "Justify", |ui| {
                ui.checkbox(&mut c.justify, "").changed()
            });
            changed |= form_row(ui, "Hyphenate", |ui| {
                ui.checkbox(&mut c.hyphenate, "").changed()
            });
        });
    });
    if changed {
        state.needs_regeneration = true;
    }
}

fn page_breaks_section(ui: &mut egui::Ui, state: &mut TypesettingState) {
    // Source-line rules apply to editable text and Markdown imports. Structured
    // HTML imports can still carry rules from saved configuration, but exposing
    // exact HTML source matching is not useful in the document-oriented UI.
    if state
        .import
        .as_ref()
        .is_some_and(|session| session.kind != InputFormat::Markdown)
    {
        return;
    }
    let mut changed = false;
    let positions = [
        (BreakPosition::After, "after"),
        (BreakPosition::Before, "before"),
        (BreakPosition::Replace, "replace"),
    ];

    section(ui, "ts_breaks_sec", "Page breaks", false, |ui| {
        ui.label(
            egui::RichText::new("Insert a page break at lines matching a pattern.")
                .small()
                .weak(),
        );

        let mut remove: Option<usize> = None;
        for (i, rule) in state.config.page_breaks.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut rule.pattern)
                            .desired_width(90.0)
                            .hint_text("e.g. -----"),
                    )
                    .changed();
                changed |= enum_selector(
                    ui,
                    &format!("ts_break_{i}"),
                    "",
                    &mut rule.position,
                    &positions,
                );
                if ui.button("✖").clicked() {
                    remove = Some(i);
                }
            });
        }

        if let Some(i) = remove {
            state.config.page_breaks.remove(i);
            changed = true;
        }
        if ui.button("➕ Add rule").clicked() {
            state
                .config
                .page_breaks
                .push(PageBreakRule::new("", BreakPosition::Replace));
            changed = true;
        }
    });

    if changed {
        state.needs_regeneration = true;
    }
}

fn actions_section(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    section_heading(ui, "Output");
    if let Some(session) = state.publication.as_mut() {
        let pending = session
            .fallback_findings
            .iter()
            .any(|finding| !session.accepted_fallbacks.contains(&finding.id));
        if pending {
            ui.colored_label(
                egui::Color32::from_rgb(210, 130, 45),
                "Non-production draft: presentation changes require review.",
            );
        }
        for finding in &session.fallback_findings {
            let mut accepted = session.accepted_fallbacks.contains(&finding.id);
            ui.label(&finding.presentation.message);
            ui.small(&finding.presentation.construct);
            if ui
                .push_id(&finding.id, |ui| {
                    ui.checkbox(
                        &mut accepted,
                        "Accept this presentation fallback for the current source and layout",
                    )
                })
                .inner
                .changed()
            {
                if accepted {
                    session.accepted_fallbacks.push(finding.id.clone());
                } else {
                    session.accepted_fallbacks.retain(|id| id != &finding.id);
                }
            }
        }
    }
    // An imported doc compiles from its cached converted artifact; plain text
    // goes through the markup path. Both are gated on having something to output.
    let converted = state
        .import
        .as_ref()
        .and_then(|i| i.converted.as_ref())
        .cloned();
    let overrides = state
        .import
        .as_ref()
        .map(|i| i.overrides.clone())
        .unwrap_or_default();
    let publication = state
        .publication
        .as_ref()
        .and_then(|session| session.publication.clone());
    let has_output =
        publication.is_some() || converted.is_some() || !state.source_text.trim().is_empty();
    let blocked = state.publication.as_ref().is_some_and(|session| {
        session
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == pj_document::Severity::Error)
            || session
                .fallback_findings
                .iter()
                .any(|finding| !session.accepted_fallbacks.contains(&finding.id))
    });
    let can_output = has_output
        && !blocked
        && !(publication.is_some() && (state.needs_regeneration || state.preview_rendering));

    if blocked {
        ui.colored_label(
            egui::Color32::from_rgb(210, 75, 70),
            "Resolve blocking preflight errors before producing output.",
        );
    }

    ui.horizontal(|ui| {
        if ui
            .add_enabled(can_output, egui::Button::new("💾 Save PDF…"))
            .clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("PDF", &["pdf"])
                .set_file_name("typeset.pdf")
                .save_file()
        {
            if let Some(publication) = &publication {
                if let Some(session) = &state.publication {
                    state.publication_request_id = state.publication_request_id.wrapping_add(1);
                    let _ = command_tx.send(PdfCommand::Typeset(TypesetCommand::Render {
                        request_id: state.publication_request_id,
                        accepted_fallbacks: session.accepted_fallbacks.clone(),
                        publication: publication.clone(),
                        edits: Arc::new(state.edit_plan.clone()),
                        config: state.config.clone(),
                        style_mode: session.style_mode,
                        overrides: session.overrides.clone(),
                        experimental_fixed_layout: session.experimental_fixed_layout,
                        target: TypesetTarget::File(path),
                    }));
                }
            } else {
                let _ = command_tx.send(match &converted {
                    Some(conv) => PdfCommand::TypesetGenerateImported {
                        body: conv.body.clone(),
                        assets: conv.assets.clone(),
                        outline: conv.outline.clone(),
                        overrides: overrides.clone(),
                        config: state.config.clone(),
                        output_path: path,
                    },
                    None => PdfCommand::TypesetGenerate {
                        input: state.to_input(),
                        config: state.config.clone(),
                        output_path: path,
                    },
                });
            }
        }

        if ui
            .add_enabled(can_output, egui::Button::new("📑 Send to Impose"))
            .on_hover_text("Typeset and load the result into the imposition mode")
            .clicked()
        {
            if let Some(publication) = &publication {
                if let Some(session) = &state.publication {
                    state.publication_request_id = state.publication_request_id.wrapping_add(1);
                    let _ = command_tx.send(PdfCommand::Typeset(TypesetCommand::Render {
                        request_id: state.publication_request_id,
                        accepted_fallbacks: session.accepted_fallbacks.clone(),
                        publication: publication.clone(),
                        edits: Arc::new(state.edit_plan.clone()),
                        config: state.config.clone(),
                        style_mode: session.style_mode,
                        overrides: session.overrides.clone(),
                        experimental_fixed_layout: session.experimental_fixed_layout,
                        target: TypesetTarget::Impose,
                    }));
                }
            } else {
                let _ = command_tx.send(match &converted {
                    Some(conv) => PdfCommand::TypesetSendImportedToImpose {
                        body: conv.body.clone(),
                        assets: conv.assets.clone(),
                        outline: conv.outline.clone(),
                        overrides: overrides.clone(),
                        config: state.config.clone(),
                    },
                    None => PdfCommand::TypesetSendToImpose {
                        input: state.to_input(),
                        config: state.config.clone(),
                    },
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_session_auto_persistence_omits_payload_and_assets() {
        let session = ImportSession {
            source: "arXiv:1706.03762".into(),
            payload: "<p>hi</p>".to_string().into(),
            kind: InputFormat::Html,
            raw_assets: vec![("fig.png".into(), vec![0u8, 1, 2, 255])].into(),
            overrides: SectionOverrides::new(),
            asset_report: None,
            // The converted cache must NOT be persisted (holds Arcs / live state).
            converted: Some(ConvertedImport {
                body: Arc::new("body".into()),
                assets: Arc::new(Vec::new()),
                outline: Arc::new(Vec::new()),
                title: Some("T".into()),
                stats: ImportStats::default(),
                conversion: pdf_async_runtime::ConversionOptions::from_config(
                    &TypesetConfig::default(),
                ),
            }),
            reconvert_requested: true,
        };
        let json = serde_json::to_string(&session).unwrap();
        assert!(!json.contains("<p>hi</p>"), "payload is transient: {json}");
        assert!(!json.contains("AAEC/w=="), "assets are transient: {json}");
        assert!(
            !json.contains("converted"),
            "converted is transient: {json}"
        );

        let back: ImportSession = serde_json::from_str(&json).unwrap();
        assert_eq!(back.source, session.source);
        assert!(back.raw_assets.is_empty());
        assert!(back.payload.is_empty());
        assert!(back.converted.is_none());
        assert!(!back.reconvert_requested);
    }

    #[test]
    fn conversion_settings_require_reconversion_but_layout_settings_do_not() {
        let base = TypesetConfig::default();
        let converted = ConvertedImport {
            body: Arc::new(String::new()),
            assets: Arc::new(Vec::new()),
            outline: Arc::new(Vec::new()),
            title: None,
            stats: ImportStats::default(),
            conversion: pdf_async_runtime::ConversionOptions::from_config(&base),
        };

        let mut layout = base.clone();
        layout.margin_inner_mm += 1.0;
        assert!(!conversion_changed(&converted, &layout));

        let mut conversion = base;
        conversion.smart_punctuation = !conversion.smart_punctuation;
        assert!(conversion_changed(&converted, &conversion));
    }

    #[test]
    fn replacing_the_source_starts_its_preview_at_the_cover() {
        let mut state = TypesettingState {
            publication_request_id: 7,
            focus_preview_request_id: 4,
            publication: Some(PublicationSession {
                accepted_fallbacks: Vec::new(),
                fallback_findings: Vec::new(),
                source: "old.epub".into(),
                style_mode: StyleMode::Publisher,
                experimental_fixed_layout: false,
                overrides: SectionOverrides::new(),
                diagnostics: Vec::new(),
                source_bytes: vec![1, 2, 3].into(),
                publication: Some(Arc::new(pj_document::Publication::default())),
            }),
            whole_book_preview_page: 10,
            selected_structure: Some(pj_document::StructureId::new("old-section")),
            preview_page_labels: vec![pj_document::PageLabel {
                physical_page: 11,
                label: "11".into(),
            }],
            ..TypesettingState::default()
        };

        state.prepare_for_new_source();

        assert_eq!(state.pending_preview_page, Some(0));
        assert_eq!(state.whole_book_preview_page, 0);
        assert_eq!(state.publication_request_id, 8);
        assert_eq!(state.focus_preview_request_id, 5);
        assert!(state.publication.is_none());
        assert!(state.selected_structure.is_none());
        assert!(state.preview_page_labels.is_empty());
    }

    #[test]
    fn restoring_the_book_invalidates_local_proofs_and_loads_the_current_book() {
        let (command_tx, mut command_rx) = pdf_async_runtime::command_channel();
        let context = command_tx.begin_job(
            pdf_async_runtime::DestinationId::Typesetting,
            pdf_async_runtime::RequestLane::Preview,
            Some(1),
        );
        let mut state = TypesettingState {
            focus_preview_request_id: 12,
            focused_preview: Some(FocusedPreview {
                focus: pj_document::StructureId::new("adventure-iv"),
                title: "Adventure IV".into(),
                page_count: 3,
            }),
            focus_preview_rendering: true,
            focus_preview_error: Some("stale failure".into()),
            last_full_preview_pdf: Some(vec![1, 2, 3]),
            last_full_preview_context: Some(context),
            last_full_preview_page_count: 240,
            ..TypesettingState::default()
        };

        assert!(restore_whole_book_preview(&mut state, &command_tx, 17));

        assert_eq!(state.focus_preview_request_id, 13);
        assert!(state.focused_preview.is_none());
        assert!(!state.focus_preview_rendering);
        assert!(state.focus_preview_error.is_none());
        assert_eq!(state.pending_preview_page, Some(17));
        match command_rx.try_recv().unwrap().command {
            PdfCommand::ViewerLoadBytes {
                pdf_bytes,
                page_count,
            } => {
                assert_eq!(pdf_bytes, vec![1, 2, 3]);
                assert_eq!(page_count, 240);
            }
            command => panic!("unexpected command: {command:?}"),
        }
    }

    /// A save written before `payload`/`kind` existed (the field was `html`, with
    /// no `kind`) restores as an HTML import.
    #[test]
    fn import_session_reads_legacy_html_field() {
        let legacy = r#"{"source":"u","html":"<p>hi</p>","raw_assets":[]}"#;
        let back: ImportSession = serde_json::from_str(legacy).unwrap();
        assert_eq!(back.payload.as_str(), "<p>hi</p>");
        assert_eq!(back.kind, InputFormat::Html);
    }
}
