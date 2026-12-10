//! Interactive Pressroom GUI for `pj-impose` (`Print Junk Impose`).
//! Opens directly onto the imposition workbench — no Home router.

mod press_bed;
mod rail;
mod schematics;
mod worker;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use pj_document::{EPUB_TO_PDF_GUIDANCE, SourceFileKind, classify_source_extension};
use pj_imposition::{
    ExportScope, ImpositionJobOptions, ImpositionPlan, PdfSourceSnapshot, parse_one_based_ranges,
};
use pj_project::{IMPOSE_EXTENSION, ImposeProject, PROJECT_EXTENSION};
use pj_runtime::{CommandSender, UpdateEnvelope, command_channel};
use pj_storage::FileWatchTracker;
use pj_ui_kit::{
    AppLogger, PrinterDialogState, ViewerState, load_app_icon, setup_fonts,
    suite_ipc::{ImposeHandoffReceiver, install_cli_symlinks},
    theme::{self, BRASS, HAIRLINE, INK, NEWSPRINT, SAGE_OK, VERMILION},
    widgets::{show_studio_rail, unit_toggle},
};
use pj_units::{Orientation, ShopConfig};

use self::press_bed::{PressBedState, show_right_press_bed};
use self::rail::{RailUiState, show_left_rail};
use self::worker::{ImposeCommand, ImposeUpdate, spawn_worker};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ExportScopeChoice {
    #[default]
    All,
    FirstSignatureProof,
    CustomSignatures,
    CustomSheets,
}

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
            .with_title("Print Junk Impose")
            .with_icon(load_app_icon()),
        ..Default::default()
    };

    eframe::run_native(
        "Print Junk Impose",
        options,
        Box::new(move |cc| {
            setup_fonts(&cc.egui_ctx);
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(ImposeApp::new(cc, &handle, initial_inputs)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("GUI runtime error: {e}"))
}

struct ImposeApp {
    command_tx: CommandSender<ImposeCommand>,
    update_rx: tokio::sync::mpsc::UnboundedReceiver<UpdateEnvelope<ImposeUpdate>>,
    shop: ShopConfig,
    printer_dialog: PrinterDialogState,

    project_path: Option<PathBuf>,
    project_title: Option<String>,
    watch_sources: bool,
    watcher: FileWatchTracker,
    handoff: ImposeHandoffReceiver,
    last_poll: Instant,

    job: ImpositionJobOptions,
    revision: u64,
    saved_revision: u64,

    snapshots: Arc<Vec<PdfSourceSnapshot>>,
    plan: Option<Arc<ImpositionPlan>>,
    plan_error: Option<String>,
    epub_notice: Option<String>,
    status_toast: Option<(String, bool)>,

    viewer: Option<ViewerState>,
    rail_ui: RailUiState,
    press_bed: PressBedState,

    scope_choice: ExportScopeChoice,
    custom_scope_range: String,
    exporting: bool,
}

impl ImposeApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        rt: &tokio::runtime::Handle,
        initial_inputs: Vec<String>,
    ) -> Self {
        let (command_tx, cmd_rx) = command_channel();
        let (update_tx, update_rx) = tokio::sync::mpsc::unbounded_channel();
        spawn_worker(rt, cmd_rx, update_tx, cc.egui_ctx.clone());

        let shop = pj_storage::load_shop_config();
        let mut job = ImpositionJobOptions::default();
        job.production.apply_printer_profile(shop.active_printer());

        let mut app = Self {
            command_tx,
            update_rx,
            shop,
            printer_dialog: PrinterDialogState::default(),
            project_path: None,
            project_title: None,
            watch_sources: true,
            watcher: FileWatchTracker::new(),
            handoff: ImposeHandoffReceiver::new(),
            last_poll: Instant::now(),
            job,
            revision: 1,
            saved_revision: 1,
            snapshots: Arc::new(Vec::new()),
            plan: None,
            plan_error: None,
            epub_notice: None,
            status_toast: None,
            viewer: None,
            rail_ui: RailUiState::default(),
            press_bed: PressBedState::default(),
            scope_choice: ExportScopeChoice::All,
            custom_scope_range: "1".into(),
            exporting: false,
        };

        if !initial_inputs.is_empty() {
            let paths: Vec<PathBuf> = initial_inputs.into_iter().map(PathBuf::from).collect();
            app.ingest_paths(paths, true);
        }

        app
    }

    fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn trigger_load_sources(&mut self, smart_defaults: bool) {
        self.bump_revision();
        self.plan_error = None;
        for path in &self.job.input_files {
            self.watcher.record(path);
        }
        let _ = self.command_tx.send(ImposeCommand::LoadSources {
            job: self.job.clone(),
            revision: self.revision,
            smart_defaults,
        });
    }

    fn trigger_replan(&mut self) {
        self.bump_revision();
        self.plan_error = None;
        let _ = self.command_tx.send(ImposeCommand::Replan {
            job: self.job.clone(),
            revision: self.revision,
        });
    }

    fn ingest_paths(&mut self, paths: Vec<PathBuf>, replace_existing: bool) {
        self.epub_notice = None;
        if paths.len() == 1
            && paths[0]
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case(IMPOSE_EXTENSION)
                        || ext.eq_ignore_ascii_case(PROJECT_EXTENSION)
                        || ext.eq_ignore_ascii_case("json")
                })
        {
            let _ = self.command_tx.send(ImposeCommand::OpenProject {
                path: paths[0].clone(),
            });
            return;
        }

        let mut pdfs = Vec::new();
        for p in paths {
            if p.extension()
                .and_then(|e| e.to_str())
                .and_then(classify_source_extension)
                == Some(SourceFileKind::Ebook)
            {
                self.epub_notice = Some(EPUB_TO_PDF_GUIDANCE.to_owned());
            } else {
                pdfs.push(p);
            }
        }

        if !pdfs.is_empty() {
            let was_empty = self.job.input_files.is_empty() || replace_existing;
            if replace_existing {
                self.job.input_files = pdfs;
                self.job.source_specs.clear();
            } else {
                self.job.input_files.extend(pdfs);
            }
            self.job.sync_specs_len();
            self.trigger_load_sources(was_empty);
        }
    }

    fn pick_pdf_files(&mut self) {
        if let Some(files) = rfd::FileDialog::new()
            .add_filter("PDF Documents", &["pdf"])
            .pick_files()
        {
            self.ingest_paths(files, false);
        }
    }

    fn open_project_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "Imposition Project",
                &[IMPOSE_EXTENSION, PROJECT_EXTENSION, "json"],
            )
            .pick_file()
        {
            let _ = self.command_tx.send(ImposeCommand::OpenProject { path });
        }
    }

    fn save_project(&mut self, save_as: bool) {
        let target = if save_as || self.project_path.is_none() {
            let default_name = self.default_stem("imposition", IMPOSE_EXTENSION);
            rfd::FileDialog::new()
                .add_filter("Print Junk Impose Project", &[IMPOSE_EXTENSION])
                .set_file_name(default_name)
                .save_file()
        } else {
            self.project_path.clone()
        };

        if let Some(path) = target {
            let project = ImposeProject {
                version: pj_project::STUDIO_ARCHIVE_VERSION,
                title: self.project_title.clone(),
                watch_sources: self.watch_sources,
                job: self.job.clone(),
            };
            let _ = self.command_tx.send(ImposeCommand::SaveProject {
                path,
                project,
                revision: self.revision,
            });
        }
    }

    fn export_pdf_dialog(&mut self) {
        let scope = match self.resolve_export_scope() {
            Ok(s) => s,
            Err(msg) => {
                self.status_toast = Some((msg, true));
                return;
            }
        };
        let suffix = match &scope {
            ExportScope::All => "imposed",
            ExportScope::Signatures(_) => "imposed-sig-proof",
            ExportScope::PhysicalSheets(_) => "imposed-sheets",
        };
        let default_name = self.default_stem(suffix, "pdf");
        if let Some(output_path) = rfd::FileDialog::new()
            .add_filter("PDF Document", &["pdf"])
            .set_file_name(default_name)
            .save_file()
        {
            self.exporting = true;
            self.status_toast = None;
            let _ = self.command_tx.send(ImposeCommand::ExportPdf {
                job: self.job.clone(),
                scope,
                output_path,
                revision: self.revision,
            });
        }
    }

    fn resolve_export_scope(&self) -> Result<ExportScope, String> {
        let max_sigs = self
            .plan
            .as_ref()
            .map_or(10_000, |p| p.signatures.len().max(1));
        let max_sheets = self
            .plan
            .as_ref()
            .map_or(10_000, |p| p.physical_sheets.len().max(1));
        match self.scope_choice {
            ExportScopeChoice::All => Ok(ExportScope::All),
            ExportScopeChoice::FirstSignatureProof => Ok(ExportScope::Signatures(vec![1])),
            ExportScopeChoice::CustomSignatures => {
                let sigs = parse_one_based_ranges(&self.custom_scope_range, max_sigs)
                    .map_err(|e| e.to_string())?;
                if sigs.is_empty() {
                    return Err("Enter at least one signature number (e.g. `1` or `2-4`).".into());
                }
                Ok(ExportScope::Signatures(sigs))
            }
            ExportScopeChoice::CustomSheets => {
                let sheets = parse_one_based_ranges(&self.custom_scope_range, max_sheets)
                    .map_err(|e| e.to_string())?;
                if sheets.is_empty() {
                    return Err("Enter at least one physical sheet number (e.g. `19-20`).".into());
                }
                Ok(ExportScope::PhysicalSheets(sheets))
            }
        }
    }

    fn default_stem(&self, suffix: &str, ext: &str) -> String {
        if let Some(first) = self.job.input_files.first()
            && let Some(stem) = first.file_stem().and_then(|s| s.to_str())
        {
            let clean = stem.strip_suffix(".block").unwrap_or(stem);
            return format!("{clean}.{suffix}.{ext}");
        }
        format!("{suffix}.{ext}")
    }

    fn drain_updates(&mut self) {
        while let Ok(envelope) = self.update_rx.try_recv() {
            match envelope.update {
                ImposeUpdate::SourcesLoaded {
                    snapshots,
                    adapted_job,
                } => {
                    self.snapshots = snapshots;
                    if let Some(adapted) = adapted_job {
                        self.job = adapted;
                    }
                }
                ImposeUpdate::PlanReady { plan } => {
                    self.plan = Some(plan);
                    self.plan_error = None;
                }
                ImposeUpdate::PlanFailed { message } => {
                    self.plan_error = Some(message);
                }
                ImposeUpdate::ExportFinished {
                    paths,
                    physical_sheets,
                } => {
                    self.exporting = false;
                    let names = paths
                        .iter()
                        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.status_toast = Some((
                        format!("Exported {physical_sheets} sheets → {names}"),
                        false,
                    ));
                }
                ImposeUpdate::ExportFailed { message } => {
                    self.exporting = false;
                    self.status_toast = Some((message, true));
                }
                ImposeUpdate::ProjectOpened { path, project } => {
                    let is_native = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case(IMPOSE_EXTENSION));
                    self.project_path = is_native.then_some(path);
                    self.project_title = project.title;
                    self.watch_sources = project.watch_sources;
                    self.job = project.job;
                    self.job.sync_specs_len();
                    self.trigger_load_sources(false);
                    if is_native {
                        self.saved_revision = self.revision;
                    }
                }
                ImposeUpdate::ProjectSaved { path, revision } => {
                    self.project_path = Some(path.clone());
                    self.saved_revision = revision;
                    self.status_toast = Some((format!("Saved {}", path.display()), false));
                }
                ImposeUpdate::ProjectFailed { message } => {
                    self.status_toast = Some((message, true));
                }
                ImposeUpdate::Viewer(vup) => {
                    let tx = self.command_tx.clone();
                    if let Some(err) = ViewerState::apply_update(&mut self.viewer, vup, |vcmd| {
                        let _ = tx.send(ImposeCommand::Viewer(vcmd));
                    }) {
                        self.status_toast = Some((err, true));
                    }
                }
            }
        }
    }

    fn poll_watchers(&mut self, ctx: &egui::Context) {
        if self.last_poll.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.last_poll = Instant::now();

        // 1. Incoming "Open in Impose →" handoffs from `pj-typeset`
        let incoming = self.handoff.poll_incoming_pdfs();
        if !incoming.is_empty() {
            self.ingest_paths(incoming, true);
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        // 2. Live file-fingerprint watching on loaded source PDFs
        if self.watch_sources && !self.job.input_files.is_empty() {
            let changed = self.watcher.poll_changed(&self.job.input_files);
            if !changed.is_empty() {
                let names = changed
                    .iter()
                    .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.status_toast = Some((format!("⟳ Reloaded updated {names}"), false));
                let _ = self.command_tx.send(ImposeCommand::LoadSources {
                    job: self.job.clone(),
                    revision: self.revision,
                    smart_defaults: false,
                });
            }
        }
    }

    fn handle_shortcuts_and_drops(&mut self, ctx: &egui::Context) {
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
        if !dropped.is_empty() {
            self.ingest_paths(dropped, false);
        }
    }
}

impl eframe::App for ImposeApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.drain_updates();
        self.poll_watchers(&ctx);
        self.handle_shortcuts_and_drops(&ctx);
        ctx.request_repaint_after(Duration::from_millis(500));

        // Printer Profile & Duplex Calibration window
        let orient =
            if self.job.production.press_sheet.width >= self.job.production.press_sheet.height {
                Orientation::Landscape
            } else {
                Orientation::Portrait
            };
        let pd_out = self.printer_dialog.show(&ctx, &mut self.shop, orient);
        if pd_out.shop_changed {
            let _ = pj_storage::save_shop_config(&self.shop);
        }
        if pd_out.apply_to_job {
            self.job
                .production
                .apply_printer_profile(self.shop.active_printer());
            if !self.job.input_files.is_empty() {
                self.trigger_replan();
            }
        }
        if let Some(cal_req) = pd_out.calibration_export {
            let _ = self.command_tx.send(ImposeCommand::ExportCalibration {
                options: cal_req.options,
                output_path: cal_req.output_path,
            });
        }

        // --- Top Studio Header Bar -------------------------------------------
        egui::Panel::top("impose_top_bar")
            .frame(
                egui::Frame::new()
                    .fill(INK)
                    .stroke(egui::Stroke::new(1.0_f32, HAIRLINE))
                    .inner_margin(egui::Margin::symmetric(12, 6)),
            )
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Print Junk Impose")
                            .font(egui::FontId::new(
                                17.5,
                                egui::FontFamily::Name("display".into()),
                            ))
                            .strong(),
                    );
                    ui.separator();

                    egui::MenuBar::new().ui(ui, |ui| {
                        ui.menu_button("File ▾", |ui| {
                            if ui.button("Add PDF Files…").clicked() {
                                ui.close();
                                self.pick_pdf_files();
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
                                        Ok((dir, linked, on_path)) => {
                                            let note = if on_path {
                                                format!(
                                                    "Linked {} into {}",
                                                    linked.join(", "),
                                                    dir.display()
                                                )
                                            } else {
                                                format!(
                                                    "Linked {} into {} (add ~/.local/bin to PATH)",
                                                    linked.join(", "),
                                                    dir.display()
                                                )
                                            };
                                            self.status_toast = Some((note, false));
                                        }
                                        Err(err) => {
                                            self.status_toast = Some((
                                                format!("CLI symlink install failed: {err}"),
                                                true,
                                            ));
                                        }
                                    }
                                }
                            }
                        });
                    });

                    let proj_label = self
                        .project_path
                        .as_deref()
                        .and_then(Path::file_name)
                        .map_or_else(
                            || "Untitled.pjimpose".to_owned(),
                            |n| n.to_string_lossy().into_owned(),
                        );
                    let dirty_mark = if self.is_dirty() { " ●" } else { "" };
                    ui.label(
                        egui::RichText::new(format!("{proj_label}{dirty_mark}"))
                            .color(NEWSPRINT)
                            .monospace(),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if unit_toggle(ui, &mut self.shop.display_unit) {
                            let _ = pj_storage::save_shop_config(&self.shop);
                        }
                        ui.separator();
                        self.printer_dialog.top_bar_pill(ui, &self.shop);
                        ui.separator();
                        let watch_label = if self.watch_sources {
                            "⟳ Watching Disk"
                        } else {
                            "⏸ Watch Paused"
                        };
                        if ui
                            .selectable_label(self.watch_sources, watch_label)
                            .on_hover_text(
                                "Automatically reload and re-impose when source PDFs are updated on disk (e.g. by Print Junk Typeset, typst watch, or LaTeX).",
                            )
                            .clicked()
                        {
                            self.watch_sources = !self.watch_sources;
                            if self.watch_sources {
                                for path in &self.job.input_files {
                                    self.watcher.record(path);
                                }
                            }
                        }
                    });
                });
            });

        // --- Left Control Rail + Sticky Bottom Job Ticket & Export -----------
        show_studio_rail(
            ui,
            "impose_left_rail",
            382.0,
            330.0..=520.0,
            self,
            |app, ui| {
                app.show_sticky_job_ticket(ui);
            },
            |app, ui| {
                let rail_out = show_left_rail(
                    ui,
                    &mut app.rail_ui,
                    &mut app.job,
                    app.plan.as_deref(),
                    app.plan_error.as_deref(),
                    app.epub_notice.as_deref(),
                    app.shop.display_unit,
                );
                if rail_out.pick_pdfs_clicked {
                    app.pick_pdf_files();
                }
                if rail_out.sources_changed {
                    if app.job.input_files.is_empty() {
                        app.plan = None;
                        app.snapshots = Arc::new(Vec::new());
                        if let Some(v) = app.viewer.take() {
                            for id in v.document_ids() {
                                let _ = app.command_tx.send(ImposeCommand::Viewer(
                                    pj_runtime::ViewerCommand::Close { doc_id: id },
                                ));
                            }
                        }
                    } else {
                        app.trigger_load_sources(false);
                    }
                } else if rail_out.options_changed && !app.job.input_files.is_empty() {
                    app.trigger_replan();
                }
            },
        );

        // --- Central Press Bed -----------------------------------------------
        let tx = self.command_tx.clone();
        let mut pick_requested = false;
        show_right_press_bed(
            ui,
            &mut self.press_bed,
            &mut self.viewer,
            self.plan.as_deref(),
            &self.snapshots,
            self.shop.display_unit,
            |vcmd| {
                let _ = tx.send(ImposeCommand::Viewer(vcmd));
            },
            || {
                pick_requested = true;
            },
        );
        if pick_requested {
            self.pick_pdf_files();
        }
    }
}

impl ImposeApp {
    fn show_sticky_job_ticket(&mut self, ui: &mut egui::Ui) {
        if let Some(plan) = &self.plan {
            let sig_str = if plan.signatures.is_empty() {
                "Flat stack".to_owned()
            } else {
                format!("{} sigs", plan.signatures.len())
            };
            ui.label(
                egui::RichText::new(format!(
                    "JOB TICKET · {} sheets · {} · {} blanks",
                    plan.statistics.physical_sheets, sig_str, plan.statistics.blank_pages
                ))
                .color(BRASS)
                .size(11.0)
                .monospace()
                .strong(),
            );
        } else {
            ui.label(
                egui::RichText::new("JOB TICKET · Waiting for source PDF")
                    .color(NEWSPRINT)
                    .size(11.0)
                    .monospace(),
            );
        }

        // Partial Export Scope Selector (for test proofs & paper-jam reprints)
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Scope:").color(NEWSPRINT).small());
            let uses_sigs = self.job.production.binding.uses_signatures();
            let needs_range = matches!(
                self.scope_choice,
                ExportScopeChoice::CustomSignatures | ExportScopeChoice::CustomSheets
            );
            let combo_w = if needs_range {
                (ui.available_width() - 74.0).max(110.0)
            } else {
                ui.available_width().max(110.0)
            };
            egui::ComboBox::from_id_salt("export_scope_combo")
                .selected_text(match self.scope_choice {
                    ExportScopeChoice::All => "All Sheets",
                    ExportScopeChoice::FirstSignatureProof => "Test Proof (Signature 1)",
                    ExportScopeChoice::CustomSignatures => "Signature Range…",
                    ExportScopeChoice::CustomSheets => "Physical Sheet Range…",
                })
                .width(combo_w)
                .truncate()
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.scope_choice,
                        ExportScopeChoice::All,
                        "All Sheets",
                    );
                    if uses_sigs {
                        ui.selectable_value(
                            &mut self.scope_choice,
                            ExportScopeChoice::FirstSignatureProof,
                            "Test Proof (Signature 1)",
                        );
                        ui.selectable_value(
                            &mut self.scope_choice,
                            ExportScopeChoice::CustomSignatures,
                            "Signature Range…",
                        );
                    }
                    ui.selectable_value(
                        &mut self.scope_choice,
                        ExportScopeChoice::CustomSheets,
                        "Physical Sheet Range (Jam Reprint)…",
                    );
                });

            if needs_range {
                ui.add(
                    egui::TextEdit::singleline(&mut self.custom_scope_range)
                        .desired_width(ui.available_width().max(52.0))
                        .hint_text("1, 3-5"),
                );
            }
        });

        let has_blocker = self.plan.as_ref().is_some_and(|p| p.has_blocking_errors());
        let can_export = !self.job.input_files.is_empty()
            && self.plan.is_some()
            && !has_blocker
            && !self.exporting;

        let btn_text = if self.exporting {
            "Exporting PDF…"
        } else if has_blocker {
            "Resolve Blocker Above to Export"
        } else {
            "Export Imposed PDF…"
        };

        let export_btn = egui::Button::new(egui::RichText::new(btn_text).strong())
            .min_size(egui::vec2(ui.available_width(), 30.0));
        if ui.add_enabled(can_export, export_btn).clicked() {
            self.export_pdf_dialog();
        }

        if let Some((msg, is_err)) = &self.status_toast {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(msg)
                        .color(if *is_err { VERMILION } else { SAGE_OK })
                        .size(11.0),
                )
                .wrap(),
            );
        }
    }
}
