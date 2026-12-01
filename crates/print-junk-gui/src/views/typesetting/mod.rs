//! Typesetting mode: lay out a text file (Plaintext / Markdown / HTML) into a
//! typeset PDF, with a live preview. Desktop-only (Typst is a native dependency).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use pdf_async_runtime::{
    ArchiveStatus, AssetReport, PdfCommand, SectionOverrides, SharedAssets, SharedOutline,
};
use pdf_typeset::{
    BreakPosition, Color, EPUB_TO_PDF_GUIDANCE, HAlign, ImportStats, InputFormat, PageBreakRule,
    SourceFileKind, TableBorder, TypesetConfig, TypesetInput, available_font_families,
    classify_source_extension,
};
use pdf_units::Orientation;

use super::ViewerState;
use crate::ui_components::{
    OptionSpec, STANDARD_PAPER_SIZES, SectionSpec, enum_combo, enum_selector, form, form_row,
    form_row_info, num_field, option_row, options_form, options_section, section_heading,
};

pub use pj_project::TypesettingWorkspace;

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
    /// Freely switchable task workspace; this is UI state, not document order.
    pub workspace: TypesettingWorkspace,
    pub preview_visible: bool,

    /// An imported document, when the source is a fetched URL/arXiv/HTML rather
    /// than the editable text above. Persisted (raw HTML + assets) so it restores
    /// offline.
    pub import: Option<ImportSession>,
    /// Retained only to guide a migrated v6 EPUB project to its replacement flow.
    pub retired_ebook_source: Option<String>,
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
    pub(crate) preview_fingerprint: u64,
    #[serde(skip)]
    pub(crate) preview_due: Option<Instant>,
    #[serde(skip)]
    pub preview_rendering: bool,
    #[serde(skip)]
    pub preview_install_policy: pdf_async_runtime::ViewerInstallPolicy,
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
            workspace: TypesettingWorkspace::Source,
            preview_visible: true,
            import: None,
            retired_ebook_source: None,
            import_input: String::new(),
            importing: false,
            import_error: None,
            available_fonts,
            heading_edit_level: 1,
            preview_viewer: None,
            needs_regeneration: false,
            preview_page_count: 0,
            preview_fingerprint: 0,
            preview_due: None,
            preview_rendering: false,
            preview_install_policy: pdf_async_runtime::ViewerInstallPolicy::PreserveLogicalLocation,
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
            .add_filter("Plain text", InputFormat::EDITABLE_EXTENSIONS)
            .pick_file()
        {
            self.load_source_file(path, command_tx);
        }
    }

    pub fn import_file_dialog(&mut self, command_tx: &pdf_async_runtime::CommandSender) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Authoring sources", InputFormat::IMPORT_EXTENSIONS)
            .pick_file()
        {
            self.load_source_file(path, command_tx);
        }
    }

    /// Load a source file by extension. Markdown/HTML documents are *imported*
    /// (read-only, with resolved images), exactly like a
    /// URL/arXiv import; plain text stays editable. Shared by the Open dialog, the
    /// Open button, and drag-and-drop.
    pub fn load_source_file(
        &mut self,
        path: PathBuf,
        command_tx: &pdf_async_runtime::CommandSender,
    ) {
        let source_kind = path
            .extension()
            .and_then(|e| e.to_str())
            .and_then(classify_source_extension);
        if source_kind == Some(SourceFileKind::Ebook) {
            self.import_error = Some(EPUB_TO_PDF_GUIDANCE.into());
            self.retired_ebook_source = Some(path.to_string_lossy().into_owned());
            self.workspace = TypesettingWorkspace::Source;
            return;
        }
        let Some(SourceFileKind::Authoring(fmt)) = source_kind else {
            self.import_error = Some(
                "Unsupported authoring source. Use plain text, Markdown, or HTML; open finished PDFs in Imposition."
                    .into(),
            );
            return;
        };
        self.prepare_for_new_source();
        match fmt {
            InputFormat::Markdown | InputFormat::Html => {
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
            InputFormat::Plaintext => {
                self.format = fmt;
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
        self.import = None;
        self.retired_ebook_source = None;
        self.source_text.clear();
        self.source_path = None;
        self.preview_page_count = 0;
        self.preview_rendering = false;
        self.preview_due = None;
        self.needs_regeneration = false;
        self.preview_install_policy = pdf_async_runtime::ViewerInstallPolicy::ResetToStart;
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
                    show_active_workspace(ui, state, command_tx);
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
                        show_active_workspace(ui, state, command_tx);
                    });
            });
        show_typeset_preview(ui, state, command_tx);
    }

    maybe_regenerate(ui.ctx(), state, command_tx);
}

fn show_job_ticket(ui: &mut egui::Ui, state: &mut TypesettingState) {
    let has_source = state.import.is_some() || !state.source_text.trim().is_empty();
    let title = (!state.config.doc_title.trim().is_empty())
        .then_some(state.config.doc_title.as_str())
        .or_else(|| {
            state
                .source_path
                .as_ref()
                .and_then(|path| path.file_stem())
                .and_then(|name| name.to_str())
        })
        .unwrap_or("Untitled document");
    ui.horizontal_wrapped(|ui| {
        ui.heading(title);
        let preview_state = if !has_source {
            "No source"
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
    });
}

fn show_workspace_tabs(ui: &mut egui::Ui, state: &mut TypesettingState) {
    ui.horizontal(|ui| {
        for (workspace, label) in [
            (TypesettingWorkspace::Source, "Source"),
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
) {
    match state.workspace {
        TypesettingWorkspace::Source => {
            ui.push_id("authoring-source-workspace", |ui| {
                source_section(ui, state, command_tx);
            });
        }
        TypesettingWorkspace::LegacyStructure => state.workspace = TypesettingWorkspace::Source,
        TypesettingWorkspace::Style => {
            ui.push_id("authoring-style-workspace", |ui| {
                page_section(ui, state);
                margins_section(ui, state);
                fonts_section(ui, state);
                headings_section(ui, state);
                spacing_section(ui, state);
                tables_section(ui, state);
                page_breaks_section(ui, state);
                document_section(ui, state);
            });
        }
        TypesettingWorkspace::Output => {
            ui.push_id("authoring-output-workspace", |ui| {
                output_summary(ui, state);
                actions_section(ui, state, command_tx);
            });
        }
    }
}

fn output_summary(ui: &mut egui::Ui, state: &TypesettingState) {
    section_heading(ui, "Output summary");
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
}

fn show_typeset_preview(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    let page_count = state.preview_page_count;
    let has_content = !state.source_text.trim().is_empty() || state.import.is_some();
    let overlay = (page_count > 0).then(|| {
        if state.preview_rendering {
            format!("Document proof: {page_count} page(s) · updating…")
        } else {
            format!("Document proof: {page_count} page(s)")
        }
    });
    super::preview::show_preview_pane(ui, &mut state.preview_viewer, command_tx, overlay, |ui| {
        if has_content {
            ui.heading("Preparing preview");
            ui.label("The last valid proof stays visible while updates render");
        } else {
            ui.heading("No document");
            ui.label("Write plain text, or import Markdown or HTML in Source");
        }
    });
}

// =============================================================================
// Sections
// =============================================================================

fn source_section(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    options_section(
        ui,
        SectionSpec::core(
            "ts_source_sec",
            "Source",
            "Write or import the document content that will be paginated into the preview.",
        ),
        |ui| {
            import_row(ui, state, command_tx);
            if state.retired_ebook_source.is_some()
                || (state.import.is_none() && state.source_text.trim().is_empty())
            {
                ebook_handoff(ui, state, command_tx);
            }
            if state.import.is_some() {
                imported_source(ui, state, command_tx);
            } else {
                editable_source(ui, state, command_tx);
            }
            if state.import.is_some() || !state.source_text.is_empty() {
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
        },
    );
}

/// The "import a document" control: a URL/arXiv/path field plus a button, shared
/// by both the text and imported modes so an import can always be started.
fn import_row(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    ui.label("Import Markdown or HTML:");
    let mut go = false;
    ui.horizontal(|ui| {
        let field = ui.add(
            egui::TextEdit::singleline(&mut state.import_input)
                .desired_width(180.0)
                .hint_text("URL, arXiv ID, or file path"),
        );
        let ready = !state.import_input.trim().is_empty() && !state.importing;
        go = (field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && ready)
            || (ui.add_enabled(ready, egui::Button::new("Import")).clicked());
    });
    if ui
        .button("Choose Markdown or HTML…")
        .on_hover_text(
            "Imported markup and required assets are included in explicit project files by default",
        )
        .clicked()
    {
        state.import_file_dialog(command_tx);
    }
    if go {
        let source = state.import_input.trim().to_string();
        if matches!(
            source
                .rsplit_once('.')
                .and_then(|(_, extension)| classify_source_extension(extension)),
            Some(SourceFileKind::Ebook)
        ) {
            state.import_error = Some(EPUB_TO_PDF_GUIDANCE.into());
            state.retired_ebook_source = Some(source);
        } else {
            state.prepare_for_new_source();
            state.importing = true;
            state.import_error = None;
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

fn ebook_handoff(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    ui.add_space(8.0);
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(egui::RichText::new("Starting from an ebook?").strong());
        ui.label("Export the ebook to PDF with Calibre, then continue in Imposition. Print Junk does not edit or repaginate EPUB files.");
        if let Some(source) = &state.retired_ebook_source {
            ui.colored_label(
                egui::Color32::from_rgb(210, 130, 45),
                format!("Previous ebook source: {source}"),
            );
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Open Calibre PDF in Imposition…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("PDF", &["pdf"])
                    .pick_file()
            {
                let _ = command_tx.send(PdfCommand::TypesetUsePdfForImpose { path });
            }
            ui.hyperlink_to(
                "Calibre PDF settings",
                "https://manual.calibre-ebook.com/generated/en/ebook-convert.html#pdf-output-options",
            );
        });
    });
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
        if ui.button("Open plain text…").clicked() {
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

    let has_input = ctx.input(|i| !i.events.is_empty());
    let pending_restore = state
        .import
        .as_ref()
        .is_some_and(|imp| imp.converted.is_none() && !imp.reconvert_requested);
    if !has_input && !state.needs_regeneration && state.preview_due.is_none() && !pending_restore {
        return;
    }

    if has_input || state.preview_fingerprint == 0 {
        let mut hasher = DefaultHasher::new();
        serde_json::to_vec(&state.config)
            .unwrap_or_default()
            .hash(&mut hasher);
        state.source_text.hash(&mut hasher);
        let fingerprint = hasher.finish();
        if fingerprint != state.preview_fingerprint {
            state.preview_fingerprint = fingerprint;
            state.needs_regeneration = true;
            state.preview_due = Some(Instant::now() + Duration::from_millis(200));
        }
    }
    if let Some(due) = state.preview_due {
        let now = Instant::now();
        if now < due {
            ctx.request_repaint_after(due.duration_since(now));
            return;
        }
        state.preview_due = None;
    }
    if let Some(import) = &mut state.import {
        match &import.converted {
            // Conversion options changed: rebuild from the cached raw source and
            // assets. Layout-only settings keep the cheap compile path.
            Some(conv) if state.needs_regeneration && conversion_changed(conv, &state.config) => {
                state.needs_regeneration = false;
                state.preview_rendering = true;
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
                state.preview_rendering = true;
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
                state.preview_rendering = true;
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
        state.preview_rendering = true;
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
    options_section(
        ui,
        SectionSpec::core(
            "ts_page_sec",
            "Page",
            "Set the finished page stock size and orientation.",
        ),
        |ui| {
            options_form(ui, "ts_page", |ui| {
                changed |= option_row(
                    ui,
                    OptionSpec::new("ts_page_size", "Page size").help(
                        "The finished book-page size, not the printer sheet used for imposition.",
                    ),
                    |ui| enum_combo(ui, "ts_paper", &mut c.page_size, STANDARD_PAPER_SIZES),
                );
                changed |= option_row(ui, OptionSpec::new("ts_orientation", "Orientation"), |ui| {
                    enum_combo(ui, "ts_orientation", &mut c.orientation, &orientations)
                });
                changed |= option_row(
                    ui,
                    OptionSpec::new("ts_page_numbers", "Page numbers").help(
                        "Adds folios to ordinary body pages; front-matter rules may suppress them.",
                    ),
                    |ui| ui.checkbox(&mut c.page_numbers, "").changed(),
                );
            });
        },
    );
    if changed {
        state.needs_regeneration = true;
    }
}

fn margins_section(ui: &mut egui::Ui, state: &mut TypesettingState) {
    let m = &mut state.config;
    let mut changed = false;
    let mm = |ui: &mut egui::Ui, value: &mut f32| num_field(ui, value, 0.0..=80.0, " mm");
    options_section(
        ui,
        SectionSpec::core(
            "ts_margins_sec",
            "Margins",
            "Define the live text area, including mirrored inner and outer binding margins.",
        ),
        |ui| {
            options_form(ui, "ts_margins", |ui| {
                changed |= option_row(ui, OptionSpec::new("ts_margin_top", "Top"), |ui| {
                    mm(ui, &mut m.margin_top_mm)
                });
                changed |= option_row(ui, OptionSpec::new("ts_margin_bottom", "Bottom"), |ui| {
                    mm(ui, &mut m.margin_bottom_mm)
                });
                changed |= option_row(ui, OptionSpec::new("ts_margin_inner", "Spine")
                .help("Inner margin at the binding edge; allow extra space for sewing, glue, or opening loss."), |ui| {
                mm(ui, &mut m.margin_inner_mm)
            });
                changed |= option_row(
                    ui,
                    OptionSpec::new("ts_margin_outer", "Fore-edge")
                        .help("Outer margin at the trimmed opening edge."),
                    |ui| mm(ui, &mut m.margin_outer_mm),
                );
            });
        },
    );
    if changed {
        state.needs_regeneration = true;
    }
}

fn fonts_section(ui: &mut egui::Ui, state: &mut TypesettingState) {
    let mut changed = false;
    options_section(
        ui,
        SectionSpec::core(
            "ts_body_sec",
            "Body text",
            "Choose the primary reading face, size, leading, and paragraph treatment.",
        ),
        |ui| {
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
        },
    );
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

    options_section(
        ui,
        SectionSpec::advanced(
            "ts_heading_sec",
            "Headings",
            "Tune the hierarchy for individual heading levels and their page behavior.",
        ),
        |ui| {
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
        },
    );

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

    options_section(
        ui,
        SectionSpec::advanced(
            "ts_table_sec",
            "Tables",
            "Control table rules, cell padding, and header emphasis.",
        ),
        |ui| {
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
        },
    );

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

    options_section(
        ui,
        SectionSpec::advanced(
            "ts_doc_sec",
            "Document and front matter",
            "Set title-page, author, running content, and front-matter conventions.",
        ),
        |ui| {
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
        },
    );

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
    options_section(
        ui,
        SectionSpec::core(
            "ts_spacing_sec",
            "Spacing",
            "Adjust paragraph rhythm, indentation, and block spacing.",
        ),
        |ui| {
            options_form(ui, "ts_spacing", |ui| {
                changed |= option_row(ui, OptionSpec::new("ts_leading", "Line leading")
                .help("Additional space between baselines, expressed relative to the body type size."), |ui| {
                num_field(ui, &mut c.line_spacing_em, 0.0..=2.0, " em")
            });
                changed |= option_row(
                    ui,
                    OptionSpec::new("ts_paragraph_gap", "Paragraph gap"),
                    |ui| num_field(ui, &mut c.paragraph_spacing_mm, 0.0..=20.0, " mm"),
                );
                changed |= option_row(ui, OptionSpec::new("ts_indent", "Indent")
                .help("First-line paragraph indent; normally avoid combining a large indent with a large paragraph gap."), |ui| {
                num_field(ui, &mut c.paragraph_indent_mm, 0.0..=30.0, " mm")
            });
                changed |= option_row(ui, OptionSpec::new("ts_justify", "Justify"), |ui| {
                    ui.checkbox(&mut c.justify, "").changed()
                });
                changed |= option_row(
                    ui,
                    OptionSpec::new("ts_hyphenate", "Hyphenate")
                        .help("Allows word breaks that improve spacing in justified text."),
                    |ui| ui.checkbox(&mut c.hyphenate, "").changed(),
                );
            });
        },
    );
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

    options_section(
        ui,
        SectionSpec::advanced(
            "ts_breaks_sec",
            "Page breaks",
            "Keep structural elements together and control recto/verso starts.",
        ),
        |ui| {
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
        },
    );

    if changed {
        state.needs_regeneration = true;
    }
}

fn actions_section(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    section_heading(ui, "Create PDF");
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
        .map_or_default(|i| i.overrides.clone());
    let can_output = converted.is_some() || !state.source_text.trim().is_empty();

    ui.horizontal(|ui| {
        if ui
            .add_enabled(can_output, egui::Button::new("💾 Save PDF…"))
            .clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("PDF", &["pdf"])
                .set_file_name("typeset.pdf")
                .save_file()
        {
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

        if ui
            .add_enabled(can_output, egui::Button::new("📑 Send to Impose"))
            .on_hover_text("Typeset and load the result into the imposition mode")
            .clicked()
        {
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
    fn epub_rejection_preserves_the_current_authoring_document() {
        let (command_tx, mut command_rx) = pdf_async_runtime::command_channel();
        let mut state = TypesettingState {
            source_text: "keep this".into(),
            ..TypesettingState::default()
        };
        state.load_source_file(PathBuf::from("book.EPUB"), &command_tx);
        assert_eq!(state.source_text, "keep this");
        assert_eq!(state.import_error.as_deref(), Some(EPUB_TO_PDF_GUIDANCE));
        assert!(command_rx.try_recv().is_err());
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
