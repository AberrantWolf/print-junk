//! Interactive Pressroom GUI for `pj-typeset` (`Print Junk Typeset`).
//! Opens directly onto the book typesetting studio and connects one-click
//! `"Open in Impose →"` to `pj-impose`.

mod rail;
mod worker;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;
use pj_document::{EPUB_TO_PDF_GUIDANCE, InputFormat, SourceFileKind, classify_source_extension};
use pj_project::{
    PROJECT_EXTENSION, SectionOverrides, TYPESET_EXTENSION, TypesetProject, TypesettingSettings,
};
use pj_runtime::{CommandSender, UpdateEnvelope, command_channel};
use pj_storage::FileWatchTracker;
use pj_typesetting::{ImportStats, OutlineEntry};
use pj_ui_kit::{
    AppLogger, ViewerState, load_app_icon, setup_fonts, show_press_bed,
    suite_ipc::install_cli_symlinks,
    theme::{self, BRASS, HAIRLINE, INK, NEWSPRINT, SAGE_OK, VERMILION},
    widgets::{format_size, show_studio_rail, unit_toggle},
};
use pj_units::{ShopConfig, Size};

use self::rail::{AuthoringTab, DesignRailState, show_typeset_rail};
use self::worker::{TypesetCommand, TypesetUpdate, spawn_worker};

const SAMPLE_WELCOME_MD: &str = "# On Bookmaking\n\nDrop a Markdown, Plain Text, or HTML manuscript onto this window, paste an **arXiv** paper ID above, or begin writing right here.\n\nWhen your typography and trim size look right, click **Open in Impose →** at the bottom of the rail to fold these pages into signatures.\n";

pub fn run(initial_inputs: Vec<String>) -> anyhow::Result<()> {
    let logger = AppLogger::new(250);
    let _ = logger.clone().init();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let handle = rt.handle().clone();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1240.0, 820.0])
            .with_min_inner_size([920.0, 620.0])
            .with_title("Print Junk Typeset")
            .with_icon(load_app_icon()),
        ..Default::default()
    };

    eframe::run_native(
        "Print Junk Typeset",
        options,
        Box::new(move |cc| {
            setup_fonts(&cc.egui_ctx);
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(TypesetApp::new(cc, &handle, initial_inputs)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("GUI runtime error: {e}"))
}

struct TypesetApp {
    command_tx: CommandSender<TypesetCommand>,
    update_rx: tokio::sync::mpsc::UnboundedReceiver<UpdateEnvelope<TypesetUpdate>>,
    shop: ShopConfig,

    project_path: Option<PathBuf>,
    settings: TypesettingSettings,
    local_overrides: SectionOverrides,
    revision: u64,
    saved_revision: u64,

    watcher: FileWatchTracker,
    last_watch_poll: Instant,
    pending_text_debounce: Option<Instant>,

    outline: Vec<OutlineEntry>,
    stats: Option<ImportStats>,
    page_count: Option<usize>,
    compile_error: Option<String>,
    epub_notice: Option<String>,
    status_toast: Option<(String, bool)>,

    viewer: Option<ViewerState>,
    rail: DesignRailState,
}

impl TypesetApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        rt: &tokio::runtime::Handle,
        initial_inputs: Vec<String>,
    ) -> Self {
        let (command_tx, cmd_rx) = command_channel();
        let (update_tx, update_rx) = tokio::sync::mpsc::unbounded_channel();
        spawn_worker(rt, cmd_rx, update_tx, cc.egui_ctx.clone());

        let settings = TypesettingSettings {
            source_text: SAMPLE_WELCOME_MD.to_owned(),
            ..TypesettingSettings::default()
        };

        let mut app = Self {
            command_tx,
            update_rx,
            shop: pj_storage::load_shop_config(),
            project_path: None,
            settings,
            local_overrides: SectionOverrides::default(),
            revision: 1,
            saved_revision: 1,
            watcher: FileWatchTracker::new(),
            last_watch_poll: Instant::now(),
            pending_text_debounce: None,
            outline: Vec::new(),
            stats: None,
            page_count: None,
            compile_error: None,
            epub_notice: None,
            status_toast: None,
            viewer: None,
            rail: DesignRailState::default(),
        };

        if let Some(first) = initial_inputs.into_iter().next() {
            app.open_input_token(&first);
        } else {
            app.trigger_prepare_and_compile(true);
        }

        app
    }

    fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn active_overrides(&self) -> SectionOverrides {
        self.settings
            .import
            .as_ref()
            .map_or_else(|| self.local_overrides.clone(), |imp| imp.overrides.clone())
    }

    fn open_input_token(&mut self, token: &str) {
        self.epub_notice = None;
        self.settings.retired_ebook_source = None;
        let path = Path::new(token);
        if path.exists() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default();
            if ext.eq_ignore_ascii_case(TYPESET_EXTENSION)
                || ext.eq_ignore_ascii_case(PROJECT_EXTENSION)
            {
                let _ = self.command_tx.send(TypesetCommand::OpenProject {
                    path: path.to_path_buf(),
                });
                return;
            }
            match classify_source_extension(ext) {
                Some(SourceFileKind::Ebook) => {
                    self.epub_notice = Some(EPUB_TO_PDF_GUIDANCE.to_owned());
                    return;
                }
                Some(SourceFileKind::Authoring(
                    fmt @ (InputFormat::Markdown | InputFormat::Plaintext),
                )) => match std::fs::read_to_string(path) {
                    Ok(content) => {
                        self.settings.import = None;
                        self.settings.source_path = Some(path.to_path_buf());
                        self.settings.format = fmt;
                        self.settings.source_text = content;
                        self.local_overrides.clear();
                        self.watcher.record(path);
                        self.trigger_prepare_and_compile(true);
                        return;
                    }
                    Err(err) => {
                        self.compile_error =
                            Some(format!("Failed to read {}: {err}", path.display()));
                        return;
                    }
                },
                Some(SourceFileKind::Authoring(InputFormat::Html)) => {
                    self.trigger_acquire_import(token.to_owned());
                    return;
                }
                None => {
                    self.compile_error = Some(format!(
                        "Unsupported file .{ext}. Open Markdown (.md), Plain Text (.txt), or HTML (.html)."
                    ));
                    return;
                }
            }
        }
        // URL or arXiv ID
        token.clone_into(&mut self.rail.url_input);
        self.trigger_acquire_import(token.to_owned());
    }

    fn trigger_acquire_import(&mut self, source: String) {
        self.bump_revision();
        self.compile_error = None;
        self.settings.source_path = None;
        let _ = self.command_tx.send(TypesetCommand::AcquireImport {
            source,
            config: self.settings.config.clone(),
            revision: self.revision,
        });
    }

    fn trigger_prepare_and_compile(&mut self, reset_scroll: bool) {
        self.bump_revision();
        self.compile_error = None;
        self.pending_text_debounce = None;
        if let Some(imp) = &self.settings.import {
            let _ = self.command_tx.send(TypesetCommand::PrepareAndCompile {
                text: (*imp.payload).clone(),
                format: imp.kind,
                source_path: None,
                raw_assets: Some(imp.raw_assets.clone()),
                overrides: imp.overrides.clone(),
                config: self.settings.config.clone(),
                reset_scroll,
                revision: self.revision,
            });
        } else {
            let _ = self.command_tx.send(TypesetCommand::PrepareAndCompile {
                text: self.settings.source_text.clone(),
                format: self.settings.format,
                source_path: self.settings.source_path.clone(),
                raw_assets: None,
                overrides: self.local_overrides.clone(),
                config: self.settings.config.clone(),
                reset_scroll,
                revision: self.revision,
            });
        }
    }

    fn trigger_fast_recompile(&mut self) {
        self.bump_revision();
        self.compile_error = None;
        let _ = self.command_tx.send(TypesetCommand::RecompileCached {
            overrides: self.active_overrides(),
            config: self.settings.config.clone(),
            revision: self.revision,
        });
    }

    fn pick_authoring_file(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "Manuscripts",
                &["md", "markdown", "txt", "text", "html", "htm", "xhtml"],
            )
            .pick_file()
        {
            self.open_input_token(&path.to_string_lossy());
        }
    }

    fn open_project_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Typeset Project", &[TYPESET_EXTENSION, PROJECT_EXTENSION])
            .pick_file()
        {
            let _ = self.command_tx.send(TypesetCommand::OpenProject { path });
        }
    }

    fn save_project(&mut self, save_as: bool) {
        let target = if save_as || self.project_path.is_none() {
            let default_name = self.default_stem("book", TYPESET_EXTENSION);
            rfd::FileDialog::new()
                .add_filter("Print Junk Typeset Project", &[TYPESET_EXTENSION])
                .set_file_name(default_name)
                .save_file()
        } else {
            self.project_path.clone()
        };

        if let Some(path) = target {
            let project = TypesetProject {
                version: pj_project::STUDIO_ARCHIVE_VERSION,
                settings: self.settings.clone(),
            };
            let _ = self.command_tx.send(TypesetCommand::SaveProject {
                path,
                project,
                revision: self.revision,
            });
        }
    }

    fn export_pdf_dialog(&mut self) {
        let default_name = self.default_stem("typeset", "pdf");
        if let Some(output_path) = rfd::FileDialog::new()
            .add_filter("PDF Document", &["pdf"])
            .set_file_name(default_name)
            .save_file()
        {
            let _ = self.command_tx.send(TypesetCommand::ExportPdf {
                output_path,
                overrides: self.active_overrides(),
                config: self.settings.config.clone(),
                revision: self.revision,
            });
        }
    }

    fn send_to_impose(&mut self) {
        let block_filename = self.default_stem("block", "pdf");
        let base_dir = self
            .settings
            .source_path
            .as_deref()
            .and_then(Path::parent)
            .or_else(|| self.project_path.as_deref().and_then(Path::parent))
            .map(Path::to_path_buf)
            .or_else(|| pj_storage::config_dir().map(|d| d.join("staging")))
            .unwrap_or_else(std::env::temp_dir);
        let staging_path = base_dir.join(block_filename);

        let _ = self.command_tx.send(TypesetCommand::OpenInImpose {
            staging_path,
            overrides: self.active_overrides(),
            config: self.settings.config.clone(),
            revision: self.revision,
        });
    }

    fn default_stem(&self, suffix: &str, ext: &str) -> String {
        if let Some(sp) = &self.settings.source_path
            && let Some(stem) = sp.file_stem().and_then(|s| s.to_str())
        {
            return format!("{stem}.{suffix}.{ext}");
        }
        if !self.settings.config.doc_title.trim().is_empty() {
            let slug: String = self
                .settings
                .config
                .doc_title
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() {
                        c.to_ascii_lowercase()
                    } else {
                        '-'
                    }
                })
                .collect();
            let trimmed = slug.trim_matches('-');
            if !trimmed.is_empty() {
                return format!("{trimmed}.{suffix}.{ext}");
            }
        }
        format!("{suffix}.{ext}")
    }

    fn drain_updates(&mut self) {
        while let Ok(env) = self.update_rx.try_recv() {
            match env.update {
                TypesetUpdate::ImportAcquired { imported } => {
                    self.settings.import = Some(imported);
                }
                TypesetUpdate::Prepared { outline, stats } => {
                    self.outline = outline;
                    self.stats = Some(stats);
                }
                TypesetUpdate::Compiled { page_count } => {
                    self.page_count = Some(page_count);
                    self.compile_error = None;
                }
                TypesetUpdate::Failed { message } => {
                    self.compile_error = Some(message);
                }
                TypesetUpdate::ExportFinished { path, page_count } => {
                    self.status_toast = Some((
                        format!("Exported {page_count} pages → {}", path.display()),
                        false,
                    ));
                }
                TypesetUpdate::SentToImpose { path } => {
                    self.status_toast = Some((
                        format!(
                            "Opened {} in Print Junk Impose (live disk watch linked)",
                            path.file_name().map_or_else(
                                || path.display().to_string(),
                                |n| n.to_string_lossy().into_owned()
                            )
                        ),
                        false,
                    ));
                }
                TypesetUpdate::ProjectOpened { path, project } => {
                    let is_native = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case(TYPESET_EXTENSION));
                    self.project_path = is_native.then_some(path);
                    self.settings = project.settings;
                    self.local_overrides.clear();
                    if let Some(sp) = &self.settings.source_path {
                        if self.settings.source_text.is_empty()
                            && let Ok(disk_txt) = std::fs::read_to_string(sp)
                        {
                            self.settings.source_text = disk_txt;
                        }
                        self.watcher.record(sp);
                    }
                    self.trigger_prepare_and_compile(true);
                    if is_native {
                        self.saved_revision = self.revision;
                    }
                }
                TypesetUpdate::ProjectSaved { path, revision } => {
                    self.project_path = Some(path.clone());
                    self.saved_revision = revision;
                    self.status_toast = Some((format!("Saved {}", path.display()), false));
                }
                TypesetUpdate::Viewer(vup) => {
                    let tx = self.command_tx.clone();
                    if let Some(err) = ViewerState::apply_update(&mut self.viewer, vup, |vcmd| {
                        let _ = tx.send(TypesetCommand::Viewer(vcmd));
                    }) {
                        self.status_toast = Some((err, true));
                    }
                }
            }
        }
    }

    fn poll_debounce_and_watch(&mut self) {
        if let Some(since) = self.pending_text_debounce
            && since.elapsed() >= Duration::from_millis(280)
        {
            self.trigger_prepare_and_compile(false);
        }

        if self.last_watch_poll.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.last_watch_poll = Instant::now();

        if self.settings.watch_source_file
            && let Some(sp) = self.settings.source_path.clone()
        {
            let changed = self.watcher.poll_changed(std::slice::from_ref(&sp));
            if !changed.is_empty()
                && let Ok(fresh) = std::fs::read_to_string(&sp)
            {
                self.settings.source_text = fresh;
                self.status_toast = Some((
                    format!(
                        "⟳ Reloaded {}",
                        sp.file_name().map_or_else(
                            || sp.display().to_string(),
                            |n| n.to_string_lossy().into_owned()
                        )
                    ),
                    false,
                ));
                self.trigger_prepare_and_compile(false);
            }
        }
    }
}

impl eframe::App for TypesetApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.drain_updates();
        self.poll_debounce_and_watch();
        ctx.request_repaint_after(Duration::from_millis(280));

        // Keyboard shortcuts & Drag-and-drop
        let mut open_proj = false;
        let mut save_proj = false;
        let mut save_as_proj = false;
        ctx.input_mut(|i| {
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::O) {
                open_proj = true;
            }
            if i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::S,
            ) {
                save_as_proj = true;
            } else if i.consume_key(egui::Modifiers::COMMAND, egui::Key::S) {
                save_proj = true;
            }
        });
        if open_proj {
            self.open_project_dialog();
        }
        if save_as_proj {
            self.save_project(true);
        } else if save_proj {
            self.save_project(false);
        }

        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if let Some(first) = dropped.first() {
            self.open_input_token(&first.to_string_lossy());
        }

        // --- Top Studio Header Bar -------------------------------------------
        egui::Panel::top("typeset_top_bar")
            .frame(
                egui::Frame::new()
                    .fill(INK)
                    .stroke(egui::Stroke::new(1.0_f32, HAIRLINE))
                    .inner_margin(egui::Margin::symmetric(12, 6)),
            )
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Print Junk Typeset")
                            .font(egui::FontId::new(
                                17.5,
                                egui::FontFamily::Name("display".into()),
                            ))
                            .strong(),
                    );
                    ui.separator();

                    egui::MenuBar::new().ui(ui, |ui| {
                        ui.menu_button("File ▾", |ui| {
                            if ui.button("Open Manuscript (.md / .txt / .html)…").clicked() {
                                ui.close();
                                self.pick_authoring_file();
                            }
                            ui.separator();
                            if ui.button("Open Project…  ⌘O").clicked() {
                                ui.close();
                                self.open_project_dialog();
                            }
                            if ui.button("Save Project  ⌘S").clicked() {
                                ui.close();
                                self.save_project(false);
                            }
                            if ui.button("Save Project As…  ⇧⌘S").clicked() {
                                ui.close();
                                self.save_project(true);
                            }
                            #[cfg(unix)]
                            {
                                ui.separator();
                                if ui.button("Install Command Line Tools…").clicked() {
                                    ui.close();
                                    match install_cli_symlinks() {
                                        Ok((dir, linked, _)) => {
                                            self.status_toast = Some((
                                                format!(
                                                    "Linked {} into {}",
                                                    linked.join(", "),
                                                    dir.display()
                                                ),
                                                false,
                                            ));
                                        }
                                        Err(err) => {
                                            self.status_toast =
                                                Some((format!("Install failed: {err}"), true));
                                        }
                                    }
                                }
                            }
                        });
                    });

                    ui.separator();
                    ui.selectable_value(
                        &mut self.rail.tab,
                        AuthoringTab::ContentAndOutline,
                        "Content & Outline",
                    );
                    ui.selectable_value(
                        &mut self.rail.tab,
                        AuthoringTab::BookDesign,
                        "Book Design",
                    );

                    ui.separator();
                    let proj_label = self
                        .project_path
                        .as_deref()
                        .and_then(Path::file_name)
                        .map_or_else(
                            || "Untitled.pjtypeset".to_owned(),
                            |n| n.to_string_lossy().into_owned(),
                        );
                    let dirty = if self.is_dirty() { " ●" } else { "" };
                    ui.label(
                        egui::RichText::new(format!("{proj_label}{dirty}"))
                            .color(NEWSPRINT)
                            .monospace(),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if unit_toggle(ui, &mut self.shop.display_unit) {
                            let _ = pj_storage::save_shop_config(&self.shop);
                        }
                        if self.settings.source_path.is_some() {
                            ui.separator();
                            let w_lbl = if self.settings.watch_source_file {
                                "⟳ Watching Disk"
                            } else {
                                "⏸ Watch Paused"
                            };
                            if ui
                                .selectable_label(self.settings.watch_source_file, w_lbl)
                                .clicked()
                            {
                                self.settings.watch_source_file = !self.settings.watch_source_file;
                                if self.settings.watch_source_file
                                    && let Some(sp) = &self.settings.source_path
                                {
                                    self.watcher.record(sp);
                                }
                            }
                        }
                    });
                });
            });

        // --- Left Authoring & Design Rail + Sticky Bottom Bar ----------------
        show_studio_rail(
            ui,
            "typeset_left_rail",
            415.0,
            350.0..=580.0,
            self,
            |app, ui| {
                let (pw, ph) = app
                    .settings
                    .config
                    .page_size
                    .dimensions_with_orientation(app.settings.config.orientation);
                let trim_sz = Size::from_mm(f64::from(pw), f64::from(ph));
                let pages_str = app
                    .page_count
                    .map_or_else(|| "…".into(), |n| format!("{n} pages"));
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!(
                            "BOOK BLOCK · {pages_str} · Trim {} (explicit /TrimBox)",
                            format_size(trim_sz, app.shop.display_unit)
                        ))
                        .color(BRASS)
                        .size(11.0)
                        .monospace()
                        .strong(),
                    )
                    .truncate(),
                );

                let ready = app.page_count.is_some();
                ui.horizontal(|ui| {
                    let half = ((ui.available_width() - 8.0) * 0.48).max(96.0);
                    if ui
                        .add_enabled(
                            ready,
                            egui::Button::new("Export PDF…").min_size(egui::vec2(half, 30.0)),
                        )
                        .clicked()
                    {
                        app.export_pdf_dialog();
                    }
                    if ui
                        .add_enabled(
                            ready,
                            egui::Button::new(
                                egui::RichText::new("Open in Impose →").strong(),
                            )
                            .min_size(egui::vec2(ui.available_width(), 30.0)),
                        )
                        .on_hover_text(
                            "Write <name>.block.pdf atomically with explicit /TrimBox and open (or update) it in Print Junk Impose.",
                        )
                        .clicked()
                    {
                        app.send_to_impose();
                    }
                });

                if let Some((msg, is_err)) = &app.status_toast {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(msg)
                                .color(if *is_err { VERMILION } else { SAGE_OK })
                                .size(11.0),
                        )
                        .wrap(),
                    );
                }
            },
            |app, ui| {
                let out = show_typeset_rail(
                    ui,
                    &mut app.rail,
                    &mut app.settings,
                    &mut app.local_overrides,
                    &app.outline,
                    app.stats,
                    app.compile_error.as_deref(),
                    app.epub_notice.as_deref(),
                    &app.shop,
                );
                if out.pick_file {
                    app.pick_authoring_file();
                }
                if out.save_source_back_to_disk
                    && let Some(sp) = app.settings.source_path.clone()
                {
                    match pj_storage::write_atomic(&sp, app.settings.source_text.as_bytes()) {
                        Ok(()) => {
                            app.watcher.record(&sp);
                            app.status_toast = Some((
                                format!("Saved manuscript to {}", sp.display()),
                                false,
                            ));
                        }
                        Err(err) => {
                            app.status_toast = Some((format!("Save failed: {err}"), true));
                        }
                    }
                }
                if let Some(url) = out.fetch_url {
                    app.trigger_acquire_import(url);
                } else if out.text_or_conversion_changed {
                    app.pending_text_debounce = Some(Instant::now());
                } else if out.style_or_outline_changed {
                    app.trigger_fast_recompile();
                }
            },
        );

        // --- Central Typeset Book Proof Bed ----------------------------------
        let (pw, ph) = self
            .settings
            .config
            .page_size
            .dimensions_with_orientation(self.settings.config.orientation);
        let slug = self.page_count.map(|n| {
            format!(
                "{n} typeset pages · Trim {} · Explicit /TrimBox ready for pj-impose",
                format_size(
                    Size::from_mm(f64::from(pw), f64::from(ph)),
                    self.shop.display_unit
                )
            )
        });
        let tx = self.command_tx.clone();
        let mut pick_clicked = false;
        show_press_bed(
            ui,
            &mut self.viewer,
            |vcmd| {
                let _ = tx.send(TypesetCommand::Viewer(vcmd));
            },
            slug.as_deref(),
            |_ui, _vs| {},
            None,
            |ui| {
                ui.add_space(18.0);
                ui.heading("Print Junk Typeset");
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(
                        "Open a Markdown, Plain Text, or HTML manuscript,\nor fetch an arXiv paper to typeset a book block.",
                    )
                    .color(NEWSPRINT),
                );
                ui.add_space(12.0);
                if ui.button("Open Manuscript…").clicked() {
                    pick_clicked = true;
                }
            },
        );
        if pick_clicked {
            self.pick_authoring_file();
        }
    }
}
