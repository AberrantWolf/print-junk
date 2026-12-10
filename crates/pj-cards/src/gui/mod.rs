//! Interactive Pressroom GUI for `pj-cards` (`Print Junk Cards`).
//! Opens directly onto the Flashcards Studio with both a **Card Loupe
//! (Front & Back Pair)** view and an in-memory **Full Cut Sheet** proof.

mod worker;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, vec2};
use pj_flashcards::{
    ColumnRole, CsvTable, Duplex, Flashcard, FlashcardLayoutPlan, FlashcardWarning,
    parse_pasted_table,
};
use pj_project::{CARDS_EXTENSION, CardsProject, FlashcardSettings, PROJECT_EXTENSION, SizingMode};
use pj_runtime::{CommandSender, UpdateEnvelope, command_channel};
use pj_storage::FileWatchTracker;
use pj_ui_kit::{
    AppLogger, OverlayPainter, PrinterDialogState, ViewerState, load_app_icon, setup_fonts,
    show_press_bed,
    suite_ipc::install_cli_symlinks,
    theme::{
        self, BRASS, HAIRLINE, INK, INK_DEEP, NEWSPRINT, PAPER, PRESS_BLUE, SAGE_OK, VERMILION,
    },
    widgets::{
        NoticeKind, STANDARD_PAPER_SIZES, SectionSpec, actionable_notice, button_group, enum_combo,
        form, form_row, format_size, length_field, notice, num_field, options_section,
        show_studio_rail, unit_toggle,
    },
};
use pj_units::{Length, Orientation, ShopConfig, Size};

use self::worker::{CardsCommand, CardsUpdate, spawn_worker};
use crate::presets::{CardPreset, options_from_settings, sync_settings_from_options};

const SAMPLE_CARDS_TSV: &str = "Front\tBack\nSignature\tA collated set of folded book leaves\nRecto\tThe front (right-hand) face of a leaf\nVerso\tThe back (left-hand) face of a leaf\n紙 (かみ)\tPaper; physical press stock\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SourceTab {
    CsvFile,
    #[default]
    PasteRows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum BedMode {
    #[default]
    CutSheetProof,
    CardLoupe,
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
            .with_inner_size([1200.0, 800.0])
            .with_min_inner_size([900.0, 600.0])
            .with_title("Print Junk Cards")
            .with_icon(load_app_icon()),
        ..Default::default()
    };

    eframe::run_native(
        "Print Junk Cards",
        options,
        Box::new(move |cc| {
            setup_fonts(&cc.egui_ctx);
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(CardsApp::new(cc, &handle, initial_inputs)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("GUI runtime error: {e}"))
}

struct CardsApp {
    command_tx: CommandSender<CardsCommand>,
    update_rx: tokio::sync::mpsc::UnboundedReceiver<UpdateEnvelope<CardsUpdate>>,
    shop: ShopConfig,
    printer_dialog: PrinterDialogState,

    project_path: Option<PathBuf>,
    project_title: Option<String>,
    watch_csv: bool,
    watcher: FileWatchTracker,
    last_watch_poll: Instant,

    source_tab: SourceTab,
    settings: FlashcardSettings,
    table: CsvTable,
    cards: Arc<Vec<Flashcard>>,
    layout_plan: Option<FlashcardLayoutPlan>,
    revision: u64,
    saved_revision: u64,

    bed_mode: BedMode,
    loupe_card_idx: usize,
    show_duplex_xray: bool,
    viewer: Option<ViewerState>,
    error_msg: Option<String>,
    status_toast: Option<(String, bool)>,
}

impl CardsApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        rt: &tokio::runtime::Handle,
        initial_inputs: Vec<String>,
    ) -> Self {
        let (command_tx, cmd_rx) = command_channel();
        let (update_tx, update_rx) = tokio::sync::mpsc::unbounded_channel();
        spawn_worker(rt, cmd_rx, update_tx, cc.egui_ctx.clone());

        let shop = pj_storage::load_shop_config();
        let mut settings = FlashcardSettings::default();
        let mut init_opts = options_from_settings(&settings);
        init_opts.apply_printer_profile(shop.active_printer());
        let (r, c) = init_opts.fit_grid_for_card_size();
        init_opts.rows = r;
        init_opts.columns = c;
        sync_settings_from_options(&mut settings, &init_opts);
        SAMPLE_CARDS_TSV.clone_into(&mut settings.paste_text);

        let mut app = Self {
            command_tx,
            update_rx,
            shop,
            printer_dialog: PrinterDialogState::default(),
            project_path: None,
            project_title: None,
            watch_csv: true,
            watcher: FileWatchTracker::new(),
            last_watch_poll: Instant::now(),
            source_tab: SourceTab::PasteRows,
            settings,
            table: CsvTable::default(),
            cards: Arc::new(Vec::new()),
            layout_plan: None,
            revision: 1,
            saved_revision: 1,
            bed_mode: BedMode::CutSheetProof,
            loupe_card_idx: 0,
            show_duplex_xray: false,
            viewer: None,
            error_msg: None,
            status_toast: None,
        };

        if let Some(first) = initial_inputs.into_iter().next() {
            app.ingest_path(PathBuf::from(first));
        } else {
            app.reparse_pasted_and_preview();
        }

        app
    }

    fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn ingest_path(&mut self, path: PathBuf) {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        if ext.eq_ignore_ascii_case(CARDS_EXTENSION) || ext.eq_ignore_ascii_case(PROJECT_EXTENSION)
        {
            let _ = self.command_tx.send(CardsCommand::OpenProject { path });
        } else {
            self.source_tab = SourceTab::CsvFile;
            self.settings.csv_path = path.to_string_lossy().into_owned();
            self.watcher.record(&path);
            self.bump_revision();
            let _ = self.command_tx.send(CardsCommand::LoadCsvFile {
                path,
                has_headers: self.settings.csv_has_headers,
                revision: self.revision,
            });
        }
    }

    fn reparse_pasted_and_preview(&mut self) {
        let (table, _) =
            parse_pasted_table(&self.settings.paste_text, self.settings.csv_has_headers);
        self.install_table(table);
    }

    fn install_table(&mut self, table: CsvTable) {
        if self.settings.column_roles.len() != table.columns.len() {
            self.settings.column_roles = table.default_roles();
        }
        self.cards = Arc::new(table.to_cards(&self.settings.column_roles, "\n"));
        self.table = table;
        self.loupe_card_idx = self.loupe_card_idx.min(self.cards.len().saturating_sub(1));
        self.trigger_preview();
    }

    fn rebuild_cards_from_roles(&mut self) {
        self.cards = Arc::new(self.table.to_cards(&self.settings.column_roles, "\n"));
        self.trigger_preview();
    }

    fn trigger_preview(&mut self) {
        self.bump_revision();
        self.error_msg = None;
        let options = options_from_settings(&self.settings);
        let _ = self.command_tx.send(CardsCommand::RenderPreview {
            cards: self.cards.clone(),
            options,
            revision: self.revision,
        });
    }

    fn pick_csv_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Delimited Card Decks", &["csv", "tsv", "txt"])
            .pick_file()
        {
            self.ingest_path(path);
        }
    }

    fn open_project_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Cards Project", &[CARDS_EXTENSION, PROJECT_EXTENSION])
            .pick_file()
        {
            let _ = self.command_tx.send(CardsCommand::OpenProject { path });
        }
    }

    fn save_project(&mut self, save_as: bool) {
        let target = if save_as || self.project_path.is_none() {
            rfd::FileDialog::new()
                .add_filter("Print Junk Cards Project", &[CARDS_EXTENSION])
                .set_file_name(self.default_stem("deck", CARDS_EXTENSION))
                .save_file()
        } else {
            self.project_path.clone()
        };
        if let Some(path) = target {
            let project = CardsProject {
                version: pj_project::STUDIO_ARCHIVE_VERSION,
                title: self.project_title.clone(),
                watch_csv: self.watch_csv,
                settings: self.settings.clone(),
            };
            let _ = self.command_tx.send(CardsCommand::SaveProject {
                path,
                project,
                revision: self.revision,
            });
        }
    }

    fn export_pdf_dialog(&mut self) {
        if let Some(output_path) = rfd::FileDialog::new()
            .add_filter("PDF Document", &["pdf"])
            .set_file_name(self.default_stem("cards", "pdf"))
            .save_file()
        {
            let options = options_from_settings(&self.settings);
            let _ = self.command_tx.send(CardsCommand::ExportPdf {
                cards: self.cards.clone(),
                options,
                output_path,
                revision: self.revision,
            });
        }
    }

    fn default_stem(&self, suffix: &str, ext: &str) -> String {
        if !self.settings.csv_path.is_empty()
            && let Some(stem) = Path::new(&self.settings.csv_path)
                .file_stem()
                .and_then(|s| s.to_str())
        {
            return format!("{stem}.{suffix}.{ext}");
        }
        format!("{suffix}.{ext}")
    }

    fn drain_updates(&mut self) {
        while let Ok(env) = self.update_rx.try_recv() {
            match env.update {
                CardsUpdate::CsvTableLoaded { table } => {
                    self.install_table(table);
                }
                CardsUpdate::LayoutPlanned { plan } => {
                    self.layout_plan = Some(plan);
                }
                CardsUpdate::ExportFinished { path, sheet_count } => {
                    self.status_toast = Some((
                        format!("Exported {sheet_count} sheets → {}", path.display()),
                        false,
                    ));
                }
                CardsUpdate::Failed { message } => {
                    self.error_msg = Some(message);
                }
                CardsUpdate::ProjectOpened { path, project } => {
                    let is_native = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case(CARDS_EXTENSION));
                    self.project_path = is_native.then_some(path);
                    self.project_title = project.title;
                    self.watch_csv = project.watch_csv;
                    self.settings = project.settings;
                    if !self.settings.csv_path.is_empty() && self.settings.paste_text.is_empty() {
                        self.source_tab = SourceTab::CsvFile;
                        let p = PathBuf::from(&self.settings.csv_path);
                        self.watcher.record(&p);
                        let _ = self.command_tx.send(CardsCommand::LoadCsvFile {
                            path: p,
                            has_headers: self.settings.csv_has_headers,
                            revision: self.revision,
                        });
                    } else {
                        self.source_tab = SourceTab::PasteRows;
                        self.reparse_pasted_and_preview();
                    }
                    if is_native {
                        self.saved_revision = self.revision;
                    }
                }
                CardsUpdate::ProjectSaved { path, revision } => {
                    self.project_path = Some(path.clone());
                    self.saved_revision = revision;
                    self.status_toast = Some((format!("Saved {}", path.display()), false));
                }
                CardsUpdate::Viewer(vup) => {
                    let tx = self.command_tx.clone();
                    if let Some(err) = ViewerState::apply_update(&mut self.viewer, vup, |vcmd| {
                        let _ = tx.send(CardsCommand::Viewer(vcmd));
                    }) {
                        self.status_toast = Some((err, true));
                    }
                }
            }
        }
    }

    fn poll_csv_watcher(&mut self) {
        if self.last_watch_poll.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.last_watch_poll = Instant::now();
        if self.watch_csv
            && self.source_tab == SourceTab::CsvFile
            && !self.settings.csv_path.is_empty()
        {
            let p = PathBuf::from(&self.settings.csv_path);
            if !self
                .watcher
                .poll_changed(std::slice::from_ref(&p))
                .is_empty()
            {
                self.status_toast = Some(("⟳ Reloaded updated CSV deck".into(), false));
                let _ = self.command_tx.send(CardsCommand::LoadCsvFile {
                    path: p,
                    has_headers: self.settings.csv_has_headers,
                    revision: self.revision,
                });
            }
        }
    }
}

impl eframe::App for CardsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.drain_updates();
        self.poll_csv_watcher();
        ctx.request_repaint_after(Duration::from_millis(500));

        // Keyboard shortcuts & Drops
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
        if let Some(first) = dropped.into_iter().next() {
            self.ingest_path(first);
        }

        // Shared Printer Profile & Duplex Calibration Dialog
        let pd_out = self
            .printer_dialog
            .show(&ctx, &mut self.shop, Orientation::Portrait);
        if pd_out.shop_changed {
            let _ = pj_storage::save_shop_config(&self.shop);
        }
        if pd_out.apply_to_job {
            let mut opts = options_from_settings(&self.settings);
            opts.apply_printer_profile(self.shop.active_printer());
            sync_settings_from_options(&mut self.settings, &opts);
            self.trigger_preview();
        }
        if let Some(cal_req) = pd_out.calibration_export {
            let _ = self.command_tx.send(CardsCommand::ExportCalibration {
                options: cal_req.options,
                output_path: cal_req.output_path,
            });
        }

        // --- Top Header Bar --------------------------------------------------
        egui::Panel::top("cards_top_bar")
            .frame(
                egui::Frame::new()
                    .fill(INK)
                    .stroke(Stroke::new(1.0_f32, HAIRLINE))
                    .inner_margin(egui::Margin::symmetric(12, 6)),
            )
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Print Junk Cards")
                            .font(FontId::new(17.5, egui::FontFamily::Name("display".into())))
                            .strong(),
                    );
                    ui.separator();

                    egui::MenuBar::new().ui(ui, |ui| {
                        ui.menu_button("File ▾", |ui| {
                            if ui.button("Open CSV / TSV Deck…").clicked() {
                                ui.close();
                                self.pick_csv_dialog();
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
                                    if let Ok((dir, linked, _)) = install_cli_symlinks() {
                                        self.status_toast = Some((
                                            format!(
                                                "Linked {} into {}",
                                                linked.join(", "),
                                                dir.display()
                                            ),
                                            false,
                                        ));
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
                            || "Untitled.pjcards".to_owned(),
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
                        ui.separator();
                        self.printer_dialog.top_bar_pill(ui, &self.shop);
                        if self.source_tab == SourceTab::CsvFile
                            && !self.settings.csv_path.is_empty()
                        {
                            ui.separator();
                            let w_lbl = if self.watch_csv {
                                "⟳ Watching CSV"
                            } else {
                                "⏸ Watch Paused"
                            };
                            if ui.selectable_label(self.watch_csv, w_lbl).clicked() {
                                self.watch_csv = !self.watch_csv;
                            }
                        }
                    });
                });
            });

        // --- Left Control Rail + Sticky Export Bar ---------------------------
        show_studio_rail(
            ui,
            "cards_left_rail",
            395.0,
            340.0..=540.0,
            self,
            |app, ui| {
                if let Some(plan) = &app.layout_plan {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!(
                                "DECK TICKET · {} cards · {}×{} ({}/sh) · {} physical sheets",
                                app.cards.len(),
                                app.settings.columns,
                                app.settings.rows,
                                plan.cards_per_sheet,
                                plan.sheet_count
                            ))
                            .color(BRASS)
                            .size(11.0)
                            .monospace()
                            .strong(),
                        )
                        .truncate(),
                    );
                }
                let can_export = !app.cards.is_empty();
                if ui
                    .add_enabled(
                        can_export,
                        egui::Button::new(egui::RichText::new("Export Flashcard PDF…").strong())
                            .min_size(vec2(ui.available_width(), 30.0)),
                    )
                    .clicked()
                {
                    app.export_pdf_dialog();
                }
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
                app.show_rail_sections(ui);
            },
        );

        // --- Right Press Bed (Full Cut Sheet vs Card Loupe) ------------------
        egui::Panel::top("cards_bed_header")
            .frame(
                egui::Frame::new()
                    .fill(INK)
                    .stroke(Stroke::new(1.0_f32, HAIRLINE))
                    .inner_margin(egui::Margin::symmetric(10, 5)),
            )
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(
                        &mut self.bed_mode,
                        BedMode::CutSheetProof,
                        "Full Cut Sheet Proof",
                    );
                    ui.selectable_value(
                        &mut self.bed_mode,
                        BedMode::CardLoupe,
                        format!("Card Loupe ({})", self.cards.len()),
                    );
                    if self.bed_mode == BedMode::CutSheetProof
                        && self.settings.duplex != Duplex::OneSided
                    {
                        ui.separator();
                        ui.checkbox(&mut self.show_duplex_xray, "Duplex Back-Cut X-Ray");
                    }
                });
            });

        match self.bed_mode {
            BedMode::CutSheetProof => self.show_cut_sheet_bed(ui),
            BedMode::CardLoupe => {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(INK_DEEP)
                            .inner_margin(egui::Margin::same(18)),
                    )
                    .show_inside(ui, |ui| {
                        self.show_card_loupe(ui);
                    });
            }
        }
    }
}

impl CardsApp {
    fn show_rail_sections(&mut self, ui: &mut egui::Ui) {
        let unit = self.shop.display_unit;
        if let Some(err) = &self.error_msg {
            notice(ui, NoticeKind::Error, err);
            ui.add_space(4.0);
        }

        // 1. Card Data & Column Roles
        options_section(
            ui,
            SectionSpec::plain("fc_data", "1. Card Data & Columns", true),
            |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .selectable_value(&mut self.source_tab, SourceTab::PasteRows, "Paste Rows")
                        .clicked()
                    {
                        self.reparse_pasted_and_preview();
                    }
                    if ui
                        .selectable_value(
                            &mut self.source_tab,
                            SourceTab::CsvFile,
                            "CSV / TSV File",
                        )
                        .clicked()
                        && !self.settings.csv_path.is_empty()
                    {
                        let p = PathBuf::from(&self.settings.csv_path);
                        let _ = self.command_tx.send(CardsCommand::LoadCsvFile {
                            path: p,
                            has_headers: self.settings.csv_has_headers,
                            revision: self.revision,
                        });
                    }
                });

                match self.source_tab {
                    SourceTab::CsvFile => {
                        ui.horizontal(|ui| {
                            if ui.button("Choose CSV / TSV…").clicked() {
                                self.pick_csv_dialog();
                            }
                            if !self.settings.csv_path.is_empty() {
                                let fname =
                                    Path::new(&self.settings.csv_path).file_name().map_or_else(
                                        || self.settings.csv_path.clone(),
                                        |n| n.to_string_lossy().into_owned(),
                                    );
                                ui.label(egui::RichText::new(fname).color(SAGE_OK).monospace());
                            }
                        });
                    }
                    SourceTab::PasteRows => {
                        let resp = ui.add(
                            egui::TextEdit::multiline(&mut self.settings.paste_text)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY)
                                .desired_rows(5)
                                .hint_text("Front\tBack\nKanji\tReading & Meaning"),
                        );
                        if resp.changed() {
                            self.reparse_pasted_and_preview();
                        }
                    }
                }

                if ui
                    .checkbox(
                        &mut self.settings.csv_has_headers,
                        "First row contains column names",
                    )
                    .changed()
                {
                    if self.source_tab == SourceTab::CsvFile && !self.settings.csv_path.is_empty() {
                        let _ = self.command_tx.send(CardsCommand::LoadCsvFile {
                            path: PathBuf::from(&self.settings.csv_path),
                            has_headers: self.settings.csv_has_headers,
                            revision: self.revision,
                        });
                    } else {
                        self.reparse_pasted_and_preview();
                    }
                }

                if !self.table.columns.is_empty() {
                    ui.add_space(4.0);
                    let mut role_changed = false;
                    let col_names = self.table.columns.clone();
                    form(ui, "fc_col_roles", |ui| {
                        for (idx, col_name) in col_names.iter().enumerate() {
                            if let Some(role) = self.settings.column_roles.get_mut(idx) {
                                role_changed |= form_row(ui, col_name, |ui| {
                                    button_group(
                                        ui,
                                        role,
                                        &[
                                            (ColumnRole::Front, "Front"),
                                            (ColumnRole::Back, "Back"),
                                            (ColumnRole::Ignore, "Ignore"),
                                        ],
                                    )
                                });
                            }
                        }
                    });
                    if role_changed {
                        self.rebuild_cards_from_roles();
                    }
                }

                if !self.cards.is_empty() {
                    ui.collapsing(format!("Card Table ({} cards)", self.cards.len()), |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("fc_table_preview")
                            .max_height(150.0)
                            .show(ui, |ui| {
                                egui::Grid::new("fc_cards_grid")
                                    .striped(true)
                                    .num_columns(3)
                                    .spacing([10.0, 4.0])
                                    .show(ui, |ui| {
                                        for (i, card) in self.cards.iter().take(200).enumerate() {
                                            let is_sel = self.loupe_card_idx == i;
                                            if ui
                                                .selectable_label(is_sel, format!("#{}", i + 1))
                                                .clicked()
                                            {
                                                self.loupe_card_idx = i;
                                                self.bed_mode = BedMode::CardLoupe;
                                            }
                                            ui.label(card.front.replace('\n', " / "));
                                            ui.label(card.back.replace('\n', " / "));
                                            ui.end_row();
                                        }
                                    });
                            });
                    });
                }
            },
        );

        // 2. Card & Sheet Layout
        options_section(
            ui,
            SectionSpec::plain("fc_layout", "2. Card & Sheet Layout", true),
            |ui| {
                let mut layout_changed = false;

                // 1-click Card & Grid Presets
                let preset_w = ((ui.available_width() - 6.0) / 2.0).max(110.0);
                egui::Grid::new("fc_presets_grid")
                    .num_columns(2)
                    .spacing([6.0, 5.0])
                    .show(ui, |ui| {
                        for (idx, &(preset, label)) in CardPreset::ALL.iter().enumerate() {
                            if ui
                                .add_sized([preset_w, 24.0], egui::Button::new(label))
                                .clicked()
                            {
                                let mut opts = options_from_settings(&self.settings);
                                self.settings.sizing_mode = preset.apply_to_options(&mut opts);
                                sync_settings_from_options(&mut self.settings, &opts);
                                layout_changed = true;
                            }
                            if idx % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });

                ui.add_space(4.0);
                form(ui, "fc_sheet_form", |ui| {
                    layout_changed |= form_row(ui, "Sheet Paper", |ui| {
                        enum_combo(
                            ui,
                            "fc_paper_combo",
                            &mut self.settings.paper_size,
                            STANDARD_PAPER_SIZES,
                        )
                    });
                    layout_changed |= form_row(ui, "Duplex Flip", |ui| {
                        button_group(
                            ui,
                            &mut self.settings.duplex,
                            &[
                                (Duplex::LongEdge, "Long Edge"),
                                (Duplex::ShortEdge, "Short Edge"),
                                (Duplex::OneSided, "One-Sided"),
                            ],
                        )
                    });
                    layout_changed |= form_row(ui, "Sizing Mode", |ui| {
                        button_group(
                            ui,
                            &mut self.settings.sizing_mode,
                            &[
                                (SizingMode::CardSize, "Card W×H → Grid"),
                                (SizingMode::Grid, "R×C Grid → Card"),
                            ],
                        )
                    });

                    match self.settings.sizing_mode {
                        SizingMode::CardSize => {
                            layout_changed |= form_row(ui, "Card W × H", |ui| {
                                let mut cw = Length::from_mm(f64::from(self.settings.card_width));
                                let mut ch = Length::from_mm(f64::from(self.settings.card_height));
                                let mut c = false;
                                ui.horizontal(|ui| {
                                    c |= length_field(ui, &mut cw, unit, 20.0..=300.0);
                                    ui.label("×");
                                    c |= length_field(ui, &mut ch, unit, 20.0..=300.0);
                                });
                                if c {
                                    self.settings.card_width = cw.mm() as f32;
                                    self.settings.card_height = ch.mm() as f32;
                                }
                                c
                            });
                        }
                        SizingMode::Grid => {
                            layout_changed |= form_row(ui, "Cols × Rows", |ui| {
                                let mut c = false;
                                ui.horizontal(|ui| {
                                    c |= num_field(ui, &mut self.settings.columns, 1..=10, " col");
                                    ui.label("×");
                                    c |= num_field(ui, &mut self.settings.rows, 1..=12, " row");
                                });
                                c
                            });
                        }
                    }

                    layout_changed |= form_row(ui, "Cut Gutter", |ui| {
                        let mut g = Length::from_mm(f64::from(self.settings.column_spacing));
                        let c = length_field(ui, &mut g, unit, 0.0..=30.0);
                        if c {
                            self.settings.column_spacing = g.mm() as f32;
                            self.settings.row_spacing = g.mm() as f32;
                        }
                        c
                    });
                    layout_changed |= form_row(ui, "Sheet Margin", |ui| {
                        let mut m = Length::from_mm(f64::from(self.settings.margin_top));
                        let c = length_field(ui, &mut m, unit, 0.0..=40.0);
                        if c {
                            let mm = m.mm() as f32;
                            self.settings.margin_top = mm;
                            self.settings.margin_bottom = mm;
                            self.settings.margin_left = mm;
                            self.settings.margin_right = mm;
                        }
                        c
                    });
                });

                let resolved = options_from_settings(&self.settings);
                sync_settings_from_options(&mut self.settings, &resolved);
                ui.label(
                    egui::RichText::new(format!(
                        "Card: {} · {}×{} ({} cards/sheet)",
                        format_size(
                            Size::from_mm(
                                f64::from(self.settings.card_width),
                                f64::from(self.settings.card_height)
                            ),
                            unit
                        ),
                        self.settings.columns,
                        self.settings.rows,
                        self.settings.columns * self.settings.rows
                    ))
                    .color(NEWSPRINT)
                    .size(11.5)
                    .monospace(),
                );

                if let Some(plan) = &self.layout_plan {
                    for w in &plan.warnings {
                        let msg = match w {
                            FlashcardWarning::GridWiderThanPrintable => {
                                "Card grid is wider than the printable sheet width."
                            }
                            FlashcardWarning::GridTallerThanPrintable => {
                                "Card grid is taller than the printable sheet height."
                            }
                            FlashcardWarning::EmptyCsv => "Card deck has 0 rows.",
                        };
                        if actionable_notice(
                            ui,
                            NoticeKind::Warning,
                            msg,
                            &[("Auto-Fit Card Size to Grid".to_owned(), ())],
                        )
                        .is_some()
                        {
                            self.settings.sizing_mode = SizingMode::Grid;
                            let fixed = options_from_settings(&self.settings);
                            sync_settings_from_options(&mut self.settings, &fixed);
                            layout_changed = true;
                        }
                    }
                }

                if layout_changed {
                    self.trigger_preview();
                }
            },
        );

        // 3. Typography
        options_section(
            ui,
            SectionSpec::plain("fc_typo", "3. Card Typography", true),
            |ui| {
                let mut typo_changed = false;
                form(ui, "fc_typo_form", |ui| {
                    typo_changed |= form_row(ui, "Front Size", |ui| {
                        ui.add(
                            egui::DragValue::new(&mut self.settings.front_font_size_pt)
                                .range(6.0..=48.0)
                                .speed(0.5)
                                .fixed_decimals(1)
                                .suffix(" pt"),
                        )
                        .changed()
                    });
                    typo_changed |= form_row(ui, "Back Size", |ui| {
                        ui.add(
                            egui::DragValue::new(&mut self.settings.back_font_size_pt)
                                .range(6.0..=48.0)
                                .speed(0.5)
                                .fixed_decimals(1)
                                .suffix(" pt"),
                        )
                        .changed()
                    });
                });
                if typo_changed {
                    self.trigger_preview();
                }
            },
        );
    }

    fn show_cut_sheet_bed(&mut self, ui: &mut egui::Ui) {
        let unit = self.shop.display_unit;
        let slug = self.layout_plan.as_ref().map(|plan| {
            let cal_note = if self.settings.duplex_calibration.is_zero() {
                "Cal: 0,0".to_owned()
            } else {
                format!(
                    "Cal: {:+.1}, {:+.1} mm",
                    self.settings.duplex_calibration.back_offset_x.mm(),
                    self.settings.duplex_calibration.back_offset_y.mm()
                )
            };
            format!(
                "{} cards · {}×{} grid · {} sheets ({cal_note}) · Card {}",
                self.cards.len(),
                self.settings.columns,
                self.settings.rows,
                plan.sheet_count,
                format_size(
                    Size::from_mm(
                        f64::from(self.settings.card_width),
                        f64::from(self.settings.card_height)
                    ),
                    unit
                )
            )
        });

        let xray_on = self.show_duplex_xray;
        let plan_ref = self.layout_plan.as_ref();
        let settings_ref = &self.settings;

        let mut overlay_fn =
            |painter: &egui::Painter, screen_rect: Rect, _pts: (f32, f32), _page_idx: usize| {
                if xray_on
                    && let Some(plan) = plan_ref
                    && let Some((pw, ph)) = Some(settings_ref.paper_size.dimensions_mm())
                        .filter(|(w, h)| *w > 0.0 && *h > 0.0)
                {
                    let xray_color = Color32::from_rgba_unmultiplied(80, 210, 235, 175);
                    for cell in &plan.cells {
                        if let Some((bx, by)) = cell.back_origin_mm {
                            let left = screen_rect.left() + (bx / pw) * screen_rect.width();
                            let right = screen_rect.left()
                                + ((bx + settings_ref.card_width) / pw) * screen_rect.width();
                            let bottom = screen_rect.bottom() - (by / ph) * screen_rect.height();
                            let top = screen_rect.bottom()
                                - ((by + settings_ref.card_height) / ph) * screen_rect.height();
                            let r =
                                Rect::from_min_max(Pos2::new(left, top), Pos2::new(right, bottom));
                            painter.rect_stroke(
                                r,
                                0.0,
                                Stroke::new(1.2_f32, xray_color),
                                StrokeKind::Inside,
                            );
                        }
                    }
                }
            };

        let overlay_arg: Option<OverlayPainter<'_>> =
            if xray_on { Some(&mut overlay_fn) } else { None };

        let tx = self.command_tx.clone();
        let mut pick_clicked = false;
        show_press_bed(
            ui,
            &mut self.viewer,
            |vcmd| {
                let _ = tx.send(CardsCommand::Viewer(vcmd));
            },
            slug.as_deref(),
            |_ui, _vs| {},
            overlay_arg,
            |ui| {
                ui.add_space(18.0);
                ui.heading("Print Junk Cards");
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(
                        "Drop a CSV / TSV file here or paste study rows on the left.",
                    )
                    .color(NEWSPRINT),
                );
                ui.add_space(12.0);
                if ui.button("Open CSV / TSV…").clicked() {
                    pick_clicked = true;
                }
            },
        );
        if pick_clicked {
            self.pick_csv_dialog();
        }
    }

    fn show_card_loupe(&mut self, ui: &mut egui::Ui) {
        if self.cards.is_empty() {
            ui.label(egui::RichText::new("No cards to preview yet.").color(NEWSPRINT));
            return;
        }
        self.loupe_card_idx = self.loupe_card_idx.min(self.cards.len() - 1);

        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.loupe_card_idx > 0, egui::Button::new("◀ Prev Card"))
                .clicked()
            {
                self.loupe_card_idx -= 1;
            }
            ui.label(
                egui::RichText::new(format!(
                    "Card {} of {}",
                    self.loupe_card_idx + 1,
                    self.cards.len()
                ))
                .strong()
                .monospace(),
            );
            if ui
                .add_enabled(
                    self.loupe_card_idx + 1 < self.cards.len(),
                    egui::Button::new("Next Card ▶"),
                )
                .clicked()
            {
                self.loupe_card_idx += 1;
            }
        });
        ui.add_space(14.0);

        let card = &self.cards[self.loupe_card_idx];
        let aspect =
            (self.settings.card_width / self.settings.card_height.max(1.0)).clamp(0.4, 2.5);
        let avail = ui.available_size();
        let card_h = (avail.y * 0.68).clamp(180.0, 420.0);
        let card_w = (card_h * aspect).min((avail.x - 48.0) * 0.48).max(140.0);
        let real_h = card_w / aspect;

        let (canvas, _) = ui.allocate_exact_size(vec2(avail.x, real_h + 44.0), Sense::hover());
        let gap = 28.0;
        let start_x = canvas.center().x - card_w - gap * 0.5;
        let front_rect = Rect::from_min_size(
            Pos2::new(start_x, canvas.top() + 24.0),
            vec2(card_w, real_h),
        );
        let back_rect = Rect::from_min_size(
            Pos2::new(start_x + card_w + gap, canvas.top() + 24.0),
            vec2(card_w, real_h),
        );

        let painter = ui.painter();
        for (rect, title, text, pt) in [
            (
                front_rect,
                "FRONT FACE",
                &card.front,
                self.settings.front_font_size_pt,
            ),
            (
                back_rect,
                "BACK FACE",
                &card.back,
                self.settings.back_font_size_pt,
            ),
        ] {
            painter.text(
                Pos2::new(rect.center().x, rect.top() - 12.0),
                Align2::CENTER_CENTER,
                title,
                FontId::monospace(11.0),
                PRESS_BLUE,
            );
            painter.rect_filled(rect, CornerRadius::same(4), PAPER);
            painter.rect_stroke(
                rect,
                CornerRadius::same(4),
                Stroke::new(1.2_f32, BRASS),
                StrokeKind::Outside,
            );
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional((pt * 1.45).clamp(13.0, 38.0)),
                Color32::from_rgb(20, 19, 15),
            );
        }
    }
}
