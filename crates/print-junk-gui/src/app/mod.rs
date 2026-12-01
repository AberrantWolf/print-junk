mod input;
mod updates;

use eframe::egui;
#[cfg(not(target_arch = "wasm32"))]
use pdf_async_runtime::ImpositionJobOptions;
use pdf_async_runtime::PdfCommand;
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;
use tokio::sync::mpsc;

use crate::logger::AppLogger;
#[cfg(not(target_arch = "wasm32"))]
use crate::startup::HomeProjectInfo;
use crate::startup::{HomeAction, Mode, StartupSettings};
use crate::views::{
    FlashcardState, ImposeState, ViewerState, show_flashcards, show_impose, show_viewer,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::views::{TypesettingState, show_typesetting};

/// eframe storage key for [`StartupSettings`].
const STARTUP_KEY: &str = "print_junk_startup";

/// eframe storage key for the auto-persisted project (all modes' settings).
#[cfg(not(target_arch = "wasm32"))]
const PROJECT_KEY: &str = "print_junk_project";

/// eframe storage key for the path of the `.pjproj` file this session is editing
/// (so Save re-saves it and the save dialog defaults to its name).
#[cfg(not(target_arch = "wasm32"))]
const CURRENT_PROJECT_KEY: &str = "print_junk_current_project";

#[cfg(not(target_arch = "wasm32"))]
const PREVIOUS_PROJECT_KEY: &str = "print_junk_previous_project";

/// Open a file for the active mode. ⌘O / Ctrl+O.
#[cfg(not(target_arch = "wasm32"))]
const OPEN_SHORTCUT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::O);

/// Save: re-save the open project (or prompt if none). ⌘S / Ctrl+S.
#[cfg(not(target_arch = "wasm32"))]
const SAVE_SHORTCUT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::S);

/// Save As: always prompt for a path. ⇧⌘S / Ctrl+Shift+S.
#[cfg(not(target_arch = "wasm32"))]
const SAVE_AS_SHORTCUT: egui::KeyboardShortcut = egui::KeyboardShortcut::new(
    egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT),
    egui::Key::S,
);

#[derive(Clone)]
struct ProgressState {
    operation: String,
    current: usize,
    total: usize,
}

pub struct PrintJunkApp {
    mode: Mode,

    // Startup selector
    startup: StartupSettings,
    show_startup: bool,

    // Logging
    logger: AppLogger,
    log_viewer_open: bool,

    // Async infrastructure
    command_tx: pdf_async_runtime::CommandSender,
    update_rx: mpsc::UnboundedReceiver<pdf_async_runtime::UpdateEnvelope>,

    // Progress tracking
    progress: std::collections::HashMap<pdf_async_runtime::JobContext, ProgressState>,
    operation_error: Option<String>,

    // Feature state
    flashcard_state: FlashcardState,
    viewer_state: Option<ViewerState>,
    impose_state: ImposeState,
    #[cfg(not(target_arch = "wasm32"))]
    typesetting_state: TypesettingState,

    // Path of the `.pjproj` file currently being edited, if any. Drives Cmd+S
    // (re-save in place) and the save dialog's default name; persisted so the
    // project identity survives a relaunch.
    #[cfg(not(target_arch = "wasm32"))]
    current_project_path: Option<PathBuf>,
    #[cfg(not(target_arch = "wasm32"))]
    previous_project: Option<crate::project::AppProject>,
    #[cfg(not(target_arch = "wasm32"))]
    project_dirty: bool,
    #[cfg(not(target_arch = "wasm32"))]
    saved_project_fingerprint: Option<u64>,
    #[cfg(not(target_arch = "wasm32"))]
    project_io: crate::project::io_worker::ProjectIo,

    // Runtime handle (native only)
    #[cfg(not(target_arch = "wasm32"))]
    _tokio_handle: tokio::runtime::Handle,
}

impl PrintJunkApp {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new(cc: &eframe::CreationContext<'_>, tokio_handle: tokio::runtime::Handle) -> Self {
        let logger = AppLogger::new(1000);
        logger.clone().init().expect("Failed to initialize logger");

        let (command_tx, command_rx) = pdf_async_runtime::command_channel();
        let (worker_update_tx, mut worker_update_rx) = mpsc::unbounded_channel();
        let (update_tx, update_rx) = mpsc::unbounded_channel();

        // Forward worker updates to the app channel, requesting repaint on each
        let repaint_ctx = cc.egui_ctx.clone();
        tokio_handle.spawn(async move {
            while let Some(update) = worker_update_rx.recv().await {
                if update_tx.send(update).is_err() {
                    break;
                }
                repaint_ctx.request_repaint();
            }
        });

        // Spawn worker task
        tokio_handle.spawn(crate::worker::worker_task(command_rx, worker_update_tx));

        log::info!("Print Junk GUI started");

        let mut startup = cc
            .storage
            .and_then(|s| eframe::get_value::<StartupSettings>(s, STARTUP_KEY))
            .unwrap_or_default();
        startup.normalize_retired_ebook_labels();

        let current_project_path = cc.storage.and_then(|storage| {
            eframe::get_value::<Option<PathBuf>>(storage, CURRENT_PROJECT_KEY)
                .flatten()
                .or_else(|| eframe::get_value::<PathBuf>(storage, CURRENT_PROJECT_KEY))
        });
        let previous_result = cc
            .storage
            .and_then(|s| s.get_string(PREVIOUS_PROJECT_KEY))
            .filter(|value| !value.trim().is_empty())
            .map(|value| crate::project::from_session_ron(&value))
            .transpose();
        let (previous_project, restore_error) = match previous_result {
            Ok(project) => (project, None),
            Err(error) => (
                None,
                Some(format!("Could not restore previous session: {error}")),
            ),
        };

        let mut app = Self {
            mode: startup.initial_mode(),
            show_startup: startup.should_show_on_launch(),
            startup,
            logger,
            log_viewer_open: false,
            project_io: crate::project::io_worker::ProjectIo::start(
                cc.egui_ctx.clone(),
                command_tx.clone(),
            ),
            command_tx,
            update_rx,
            progress: std::collections::HashMap::new(),
            operation_error: restore_error,
            flashcard_state: FlashcardState::default(),
            viewer_state: None,
            impose_state: ImposeState::default(),
            typesetting_state: TypesettingState::default(),
            current_project_path,
            previous_project,
            project_dirty: false,
            saved_project_fingerprint: None,
            _tokio_handle: tokio_handle,
        };
        // Restore the last session's settings and re-load any referenced files.
        app.restore_session(cc.storage);
        if app.current_project_path.is_some() {
            app.saved_project_fingerprint = Some(app.project_fingerprint());
        }
        app
    }

    #[cfg(target_arch = "wasm32")]
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let logger = AppLogger::new(1000);
        logger.clone().init().expect("Failed to initialize logger");

        let (command_tx, command_rx) = pdf_async_runtime::command_channel();
        let (worker_update_tx, mut worker_update_rx) = mpsc::unbounded_channel();
        let (update_tx, update_rx) = mpsc::unbounded_channel();

        // Forward worker updates to the app channel, requesting repaint on each
        let repaint_ctx = cc.egui_ctx.clone();
        wasm_bindgen_futures::spawn_local(async move {
            while let Some(update) = worker_update_rx.recv().await {
                if update_tx.send(update).is_err() {
                    break;
                }
                repaint_ctx.request_repaint();
            }
        });

        // Spawn worker task using wasm-bindgen-futures
        wasm_bindgen_futures::spawn_local(crate::worker::worker_task(command_rx, worker_update_tx));

        log::info!("Print Junk GUI started");

        let mut startup = cc
            .storage
            .and_then(|s| eframe::get_value::<StartupSettings>(s, STARTUP_KEY))
            .unwrap_or_default();
        startup.normalize_retired_ebook_labels();

        Self {
            mode: startup.initial_mode(),
            show_startup: startup.should_show_on_launch(),
            startup,
            logger,
            log_viewer_open: false,
            command_tx,
            update_rx,
            progress: std::collections::HashMap::new(),
            operation_error: None,
            flashcard_state: FlashcardState::default(),
            viewer_state: None,
            impose_state: ImposeState::default(),
        }
    }

    /// Embedded mode preview viewers. `PdfUpdate::ViewerPageRendered`/`ViewerClosed`
    /// are routed to whichever of these owns the matching document. Add a new
    /// mode's preview here and the rendering/close plumbing picks it up.
    fn preview_viewers_mut(&mut self) -> Vec<&mut Option<ViewerState>> {
        let viewers: Vec<&mut Option<ViewerState>> = vec![
            &mut self.flashcard_state.preview_viewer,
            &mut self.impose_state.preview_viewer,
            #[cfg(not(target_arch = "wasm32"))]
            &mut self.typesetting_state.preview_viewer,
        ];
        viewers
    }

    /// Exact document-owner routing for page renders and failures. This includes
    /// pending documents participating in an atomic preview swap.
    fn viewer_for_document_mut(
        &mut self,
        doc_id: pdf_async_runtime::DocumentId,
    ) -> Option<&mut ViewerState> {
        if self
            .viewer_state
            .as_ref()
            .is_some_and(|viewer| viewer.owns_document(doc_id))
        {
            return self.viewer_state.as_mut();
        }
        if self
            .flashcard_state
            .preview_viewer
            .as_ref()
            .is_some_and(|viewer| viewer.owns_document(doc_id))
        {
            return self.flashcard_state.preview_viewer.as_mut();
        }
        if self
            .impose_state
            .preview_viewer
            .as_ref()
            .is_some_and(|viewer| viewer.owns_document(doc_id))
        {
            return self.impose_state.preview_viewer.as_mut();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self
            .typesetting_state
            .preview_viewer
            .as_ref()
            .is_some_and(|viewer| viewer.owns_document(doc_id))
        {
            return self.typesetting_state.preview_viewer.as_mut();
        }
        None
    }

    /// Restore the auto-persisted project from eframe storage on launch.
    #[cfg(not(target_arch = "wasm32"))]
    fn begin_project_session(&mut self) {
        let documents: Vec<_> = self
            .preview_viewers_mut()
            .into_iter()
            .filter_map(Option::take)
            .flat_map(|viewer| viewer.document_ids().collect::<Vec<_>>())
            .collect();
        self.command_tx.new_session();
        for doc_id in documents {
            let _ = self.command_tx.send(PdfCommand::ViewerClose { doc_id });
        }
        self.progress.clear();
        self.operation_error = None;
    }

    /// Restore the auto-persisted project from eframe storage on launch.
    #[cfg(not(target_arch = "wasm32"))]
    fn restore_session(&mut self, storage: Option<&dyn eframe::Storage>) {
        if let Some(value) = storage.and_then(|s| s.get_string(PROJECT_KEY)) {
            match crate::project::from_session_ron(&value) {
                Ok(project) => self.apply_project(project),
                Err(error) => {
                    self.operation_error = Some(format!("Could not restore session: {error}"));
                }
            }
        }
    }

    /// Replace every mode's settings with a loaded project, then re-load any
    /// referenced files from their stored paths (contents are never persisted).
    #[cfg(not(target_arch = "wasm32"))]
    fn apply_project(&mut self, project: crate::project::AppProject) {
        self.begin_project_session();
        let legacy = project.version < 3;
        // Flashcards: settings + re-load the CSV from its path.
        self.flashcard_state = project.flashcards.into();
        if legacy {
            self.flashcard_state.normalize_legacy_measurements();
        }
        if !self.flashcard_state.csv_path.is_empty() {
            let _ = self.command_tx.send(PdfCommand::FlashcardsLoadCsv {
                input_path: PathBuf::from(self.flashcard_state.csv_path.clone()),
                has_headers: self.flashcard_state.csv_has_headers,
            });
        } else if !self.flashcard_state.paste_text.is_empty() {
            let _ = self.command_tx.send(PdfCommand::FlashcardsLoadText {
                text: self.flashcard_state.paste_text.clone(),
                has_headers: self.flashcard_state.csv_has_headers,
            });
        }

        // Imposition: options carry the input PDF paths; refresh stats + preview.
        self.impose_state.options = if legacy {
            log::warn!(
                "Legacy project loaded: flashcard and authoring settings were retained, but imposition settings were reset because professional finished-size and bleed choices require explicit review"
            );
            ImpositionJobOptions::default()
        } else {
            project.impose
        };
        self.impose_state.migration_notice = legacy.then(|| "This legacy project’s flashcard and authoring settings were retained. Imposition settings were reset because finished-size and bleed choices now require explicit review.".to_string());
        self.impose_state.invalidate_preview();
        let _ = self.command_tx.send(PdfCommand::ImposeCalculateStats {
            revision: self.impose_state.preview_revision,
            options: self.impose_state.options.clone(),
        });

        // Typesetting: settings + re-enumerate fonts + re-load the source file.
        let available_fonts = std::mem::take(&mut self.typesetting_state.available_fonts);
        self.typesetting_state = project.typesetting.into();
        self.typesetting_state.available_fonts = available_fonts;
        if self
            .typesetting_state
            .source_path
            .as_ref()
            .and_then(|path| path.extension())
            .and_then(|extension| extension.to_str())
            .and_then(pdf_typeset::classify_source_extension)
            == Some(pdf_typeset::SourceFileKind::Ebook)
        {
            let source = self
                .typesetting_state
                .source_path
                .take()
                .expect("checked source path")
                .to_string_lossy()
                .into_owned();
            self.typesetting_state.retired_ebook_source = Some(source.clone());
            self.typesetting_state.import_error = Some(format!(
                "This session referenced {source}. {}",
                pdf_typeset::EPUB_TO_PDF_GUIDANCE
            ));
            self.typesetting_state.workspace = crate::views::TypesettingWorkspace::Source;
        }
        if let Some(source) = &self.typesetting_state.retired_ebook_source {
            self.typesetting_state.import_error = Some(format!(
                "This project referenced {source}. {}",
                pdf_typeset::EPUB_TO_PDF_GUIDANCE
            ));
            self.typesetting_state.workspace = crate::views::TypesettingWorkspace::Source;
        }
        if let Some(import) = &self.typesetting_state.import
            && import.payload.is_empty()
        {
            self.typesetting_state.importing = true;
            let _ = self.command_tx.send(PdfCommand::TypesetImport {
                source: import.source.clone(),
                config: self.typesetting_state.config.clone(),
            });
        } else if !self.typesetting_state.source_text.is_empty() {
            self.typesetting_state.needs_regeneration = true;
        } else if let Some(path) = self.typesetting_state.source_path.clone() {
            self.typesetting_state.importing = true;
            if self
                .command_tx
                .send(PdfCommand::TypesetLoadEditable { path })
                .is_err()
            {
                self.typesetting_state.importing = false;
                self.operation_error = Some("Text restore worker is unavailable".into());
            }
        }
    }

    /// Borrowed view of the current settings for serialization.
    #[cfg(not(target_arch = "wasm32"))]
    fn project_ref(&self) -> crate::project::ProjectRef<'_> {
        crate::project::ProjectRef {
            version: crate::project::PROJECT_VERSION,
            flashcards: &self.flashcard_state,
            impose: &self.impose_state.options,
            typesetting: &self.typesetting_state,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn project_fingerprint(&self) -> u64 {
        crate::project::input_fingerprint(&self.project_ref())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn snapshot_project(&self) -> crate::project::AppProject {
        crate::project::capture(&self.project_ref())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn home_project_info(&self) -> Option<HomeProjectInfo> {
        let summary = crate::project::summary(&self.project_ref());
        let has_content = !summary.modules.is_empty() || self.current_project_path.is_some();
        has_content.then(|| HomeProjectInfo {
            name: self
                .current_project_path
                .as_ref()
                .and_then(|path| path.file_stem())
                .map_or_else(
                    || "Unsaved project".into(),
                    |name| name.to_string_lossy().into_owned(),
                ),
            title: summary.title,
            path: self.current_project_path.clone(),
            dirty: self.project_dirty || self.current_project_path.is_none(),
            modules: summary.modules,
            badges: summary.source_badges,
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start_new_project(&mut self, mode: Mode) {
        self.begin_project_session();
        self.previous_project = Some(self.snapshot_project());
        self.flashcard_state = FlashcardState::default();
        self.impose_state = ImposeState::default();
        self.typesetting_state = TypesettingState::default();
        self.viewer_state = None;
        self.current_project_path = None;
        self.saved_project_fingerprint = None;
        self.project_dirty = false;
        self.mode = mode;
        self.show_startup = false;
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn restore_previous_project(&mut self) {
        if let Some(project) = self.previous_project.take() {
            self.apply_project(project);
            self.current_project_path = None;
            self.saved_project_fingerprint = None;
            self.project_dirty = true;
            self.show_startup = false;
        }
    }

    /// Save the project: re-save the file this session is editing if there is
    /// one, otherwise prompt for a path. Bound to Cmd+S.
    #[cfg(not(target_arch = "wasm32"))]
    fn save_project(&mut self) {
        match self.current_project_path.clone() {
            Some(path) => self.write_project(path),
            None => self.save_project_dialog(),
        }
    }

    /// Prompt for a path and save the project. The dialog defaults to the
    /// current project's name so re-saving keeps it.
    #[cfg(not(target_arch = "wasm32"))]
    fn save_project_dialog(&mut self) {
        let default_name = self
            .current_project_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or_else(
                || "project.pjproj".to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Print Junk Project", &[crate::project::PROJECT_EXTENSION])
            .set_file_name(default_name)
            .save_file()
        {
            self.write_project(path);
        }
    }

    /// Write the project to `path` and adopt it as the current project.
    #[cfg(not(target_arch = "wasm32"))]
    fn write_project(&mut self, path: PathBuf) {
        if !self.typesetting_state.include_imported_sources
            && (!self.typesetting_state.source_text.is_empty()
                || !self.flashcard_state.paste_text.is_empty())
        {
            self.operation_error = Some("Reference-only save: editable text and pasted flashcards are not embedded. Unsaved buffer contents cannot be restored from this file; enable portable sources to retain them.".into());
        }
        let fingerprint = self.project_fingerprint();
        let context = self.command_tx.begin_job(
            pdf_async_runtime::DestinationId::Project,
            pdf_async_runtime::RequestLane::Save,
            Some(fingerprint),
        );
        let snapshot = crate::project::capture(&self.project_ref());
        let request = crate::project::io_worker::Request {
            context,
            path,
            operation: crate::project::io_worker::Operation::Save(Box::new(snapshot)),
        };
        if self.project_io.sender.send(request).is_err() {
            self.operation_error = Some(
                "Project save worker is unavailable; the existing file was not replaced.".into(),
            );
        } else {
            self.progress.insert(
                context,
                ProgressState {
                    operation: "Saving project".into(),
                    current: 0,
                    total: 1,
                },
            );
        }
    }

    /// Prompt for a `.pjproj` file and load it.
    #[cfg(not(target_arch = "wasm32"))]
    fn open_project_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Print Junk Project", &[crate::project::PROJECT_EXTENSION])
            .pick_file()
        {
            self.open_project_path(path);
        }
    }

    /// Load a project from a known path (used by the dialog and the recent list).
    #[cfg(not(target_arch = "wasm32"))]
    fn open_project_path(&mut self, path: PathBuf) {
        let context = self.command_tx.begin_job(
            pdf_async_runtime::DestinationId::Project,
            pdf_async_runtime::RequestLane::Import,
            Some(self.project_fingerprint()),
        );
        let request = crate::project::io_worker::Request {
            context,
            path,
            operation: crate::project::io_worker::Operation::Open,
        };
        if self.project_io.sender.send(request).is_err() {
            self.operation_error = Some(
                "Project open worker is unavailable; the current project was retained.".into(),
            );
        } else {
            self.progress.insert(
                context,
                ProgressState {
                    operation: "Opening project".into(),
                    current: 0,
                    total: 1,
                },
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn process_project_completions(&mut self) {
        use crate::project::io_worker::Outcome;
        while let Ok(completion) = self.project_io.receiver.try_recv() {
            self.progress.remove(&completion.context);
            if !self.command_tx.accepts(completion.context) {
                continue;
            }
            let summary = match completion.outcome {
                Outcome::Superseded => continue,
                Outcome::Saved(summary) => {
                    self.current_project_path = Some(completion.path.clone());
                    self.saved_project_fingerprint = Some(completion.context.revision.0);
                    self.project_dirty =
                        self.project_fingerprint() != completion.context.revision.0;
                    summary
                }
                Outcome::Opened(project) => {
                    if self.project_fingerprint() != completion.context.revision.0 {
                        self.operation_error = Some("The current project changed while the file was opening. It was retained; open the file again when ready.".into());
                        continue;
                    }
                    let summary = project.summary.clone();
                    self.apply_project(*project);
                    self.current_project_path = Some(completion.path.clone());
                    self.saved_project_fingerprint = Some(self.project_fingerprint());
                    self.project_dirty = false;
                    summary
                }
                Outcome::Failed(message) => {
                    log::error!("{message}");
                    self.operation_error = Some(message);
                    continue;
                }
            };
            self.startup.push_recent_project(
                completion.path,
                crate::startup::RecentProjectSummary {
                    title: summary.title,
                    modules: summary.modules,
                    badges: summary.source_badges,
                },
            );
        }
    }
}

impl eframe::App for PrintJunkApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // egui 0.34 hands us a `Ui` instead of a `Context`. Most of the loop below
        // still works against a `Context` (input, textures, floating windows), so
        // take a cheap clone; panels are shown with `show_inside(ui, …)`.
        let ctx = ui.ctx().clone();
        #[cfg(not(target_arch = "wasm32"))]
        self.process_project_completions();

        // Handle drag-and-drop routed by current mode
        self.handle_input_and_shortcuts(&ctx);

        let had_worker_updates = self.drain_worker_updates();

        #[cfg(not(target_arch = "wasm32"))]
        let mut pending_open: Option<PathBuf> = None;

        egui::Panel::top("menu").show_inside(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.menu_button("☰", |ui| {
                    // Every item carries a leading emoji so the labels line up in
                    // a column (equal-width icon gutter), not ragged at the left.
                    if ui.button("🏠 Home").clicked() {
                        self.show_startup = true;
                        ui.close();
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        ui.separator();
                        let save = egui::Button::new("💾 Save")
                            .shortcut_text(ui.ctx().format_shortcut(&SAVE_SHORTCUT));
                        if ui.add(save).clicked() {
                            self.save_project();
                            ui.close();
                        }
                        let save_as = egui::Button::new("📄 Save As…")
                            .shortcut_text(ui.ctx().format_shortcut(&SAVE_AS_SHORTCUT));
                        if ui.add(save_as).clicked() {
                            self.save_project_dialog();
                            ui.close();
                        }
                        if ui.button("📂 Open Project…").clicked() {
                            self.open_project_dialog();
                            ui.close();
                        }
                        ui.menu_button("🕘 Recent Projects", |ui| {
                            if self.startup.recent_projects.is_empty() {
                                ui.label("(none)");
                            }
                            for path in &self.startup.recent_projects {
                                let label = path.file_name().map_or_else(
                                    || path.display().to_string(),
                                    |n| n.to_string_lossy().into_owned(),
                                );
                                if ui.button(format!("📄 {label}")).clicked() {
                                    pending_open = Some(path.clone());
                                    ui.close();
                                }
                            }
                        });
                    }
                });
                ui.separator();
                if self.show_startup {
                    ui.label(egui::RichText::new("HOME").monospace().strong());
                } else {
                    crate::views::tab_bar::show_tabs(ui, &mut self.mode);
                }
            });
        });

        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = pending_open {
            self.open_project_path(path);
        }

        // Status bar at bottom
        egui::Panel::bottom("status").show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                // Show progress bar
                if let Some((_, progress)) = self
                    .progress
                    .iter()
                    .max_by_key(|(context, _)| context.request.0)
                {
                    ui.label(&progress.operation);
                    ui.add(
                        egui::ProgressBar::new(
                            progress.current as f32 / progress.total.max(1) as f32,
                        )
                        .show_percentage(),
                    );
                    ctx.request_repaint(); // Keep updating during operations
                } else if let Some(latest) = self.logger.latest_message()
                    && ui.link(&latest).clicked()
                {
                    self.log_viewer_open = true;
                }
                #[cfg(not(target_arch = "wasm32"))]
                if self.previous_project.is_some()
                    && ui.button("Restore previous session").clicked()
                {
                    self.restore_previous_project();
                }
            });
        });

        // Log viewer window
        if let Some(message) = self.operation_error.clone() {
            let mut open = true;
            egui::Window::new("Operation failed")
                .open(&mut open)
                .show(&ctx, |ui| {
                    ui.label(message);
                });
            if !open {
                self.operation_error = None;
            }
        }
        egui::Window::new("Log Viewer")
            .open(&mut self.log_viewer_open)
            .default_size([800.0, 400.0])
            .show(&ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Application Logs");
                    if ui.button("Clear").clicked() {
                        self.logger.clear();
                    }
                });

                ui.separator();

                egui::ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        let entries = self.logger.get_entries();

                        for entry in entries.iter().rev() {
                            ui.horizontal(|ui| {
                                // Timestamp
                                ui.label(
                                    egui::RichText::new(
                                        entry.timestamp.format("%H:%M:%S%.3f").to_string(),
                                    )
                                    .monospace()
                                    .color(egui::Color32::GRAY),
                                );

                                // Level with color
                                let (level_text, level_color) = match entry.level {
                                    log::Level::Error => {
                                        ("ERROR", egui::Color32::from_rgb(255, 80, 80))
                                    }
                                    log::Level::Warn => {
                                        ("WARN ", egui::Color32::from_rgb(255, 200, 80))
                                    }
                                    log::Level::Info => {
                                        ("INFO ", egui::Color32::from_rgb(80, 200, 255))
                                    }
                                    log::Level::Debug => {
                                        ("DEBUG", egui::Color32::from_rgb(200, 200, 200))
                                    }
                                    log::Level::Trace => {
                                        ("TRACE", egui::Color32::from_rgb(150, 150, 150))
                                    }
                                };

                                ui.label(
                                    egui::RichText::new(level_text)
                                        .monospace()
                                        .color(level_color),
                                );

                                // Module
                                ui.label(
                                    egui::RichText::new(&entry.target)
                                        .monospace()
                                        .color(egui::Color32::from_rgb(150, 150, 255)),
                                );

                                // Message
                                ui.label(&entry.message);
                            });
                        }
                    });
            });

        let mut home_action = None;
        egui::CentralPanel::default().show_inside(ui, |ui| {
            if self.show_startup {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let home_info = self.home_project_info();
                    home_action = crate::startup::show_home(
                        ui,
                        &mut self.startup,
                        home_info.as_ref(),
                        self.previous_project.is_some(),
                    );
                }
                #[cfg(target_arch = "wasm32")]
                {
                    home_action = crate::startup::show_home(ui, &mut self.startup, None, false);
                }
                return;
            }
            match self.mode {
                Mode::Viewer => show_viewer(ui, &mut self.viewer_state, &self.command_tx),
                Mode::Flashcards => {
                    show_flashcards(ui, &mut self.flashcard_state, &self.command_tx);
                }
                Mode::Impose => show_impose(ui, &mut self.impose_state, &self.command_tx),
                Mode::Typesetting => {
                    #[cfg(not(target_arch = "wasm32"))]
                    show_typesetting(ui, &mut self.typesetting_state, &self.command_tx);
                    #[cfg(target_arch = "wasm32")]
                    ui.centered_and_justified(|ui| {
                        ui.label("Authoring is only available in the desktop app.");
                    });
                }
            }
        });

        if let Some(action) = home_action {
            match action {
                HomeAction::Continue => self.show_startup = false,
                HomeAction::New(mode) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    self.start_new_project(mode);
                    #[cfg(target_arch = "wasm32")]
                    {
                        self.mode = mode;
                        self.show_startup = false;
                    }
                }
                #[cfg(not(target_arch = "wasm32"))]
                HomeAction::OpenProject => self.open_project_dialog(),
                #[cfg(not(target_arch = "wasm32"))]
                HomeAction::OpenRecent(path) => {
                    self.open_project_path(path);
                    self.show_startup = false;
                }
                #[cfg(not(target_arch = "wasm32"))]
                HomeAction::RestorePrevious => self.restore_previous_project(),
                #[cfg(target_arch = "wasm32")]
                HomeAction::OpenProject | HomeAction::RestorePrevious => {}
            }
        }

        #[cfg(not(target_arch = "wasm32"))]
        if had_worker_updates || ctx.input(|i| !i.events.is_empty()) {
            let fingerprint = self.project_fingerprint();
            self.project_dirty = self
                .saved_project_fingerprint
                .is_none_or(|saved| saved != fingerprint);
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.startup.last_mode = self.mode;
        eframe::set_value(storage, STARTUP_KEY, &self.startup);
        // Auto-persist all modes' settings (and file paths, not contents).
        #[cfg(not(target_arch = "wasm32"))]
        eframe::set_value(
            storage,
            PROJECT_KEY,
            &crate::project::session_settings(&self.project_ref()),
        );
        // Remember which `.pjproj` is being edited so Cmd+S re-saves it. Store
        // `None` too; otherwise a new project inherits the previous launch's
        // path because eframe Storage has no remove operation.
        #[cfg(not(target_arch = "wasm32"))]
        eframe::set_value(storage, CURRENT_PROJECT_KEY, &self.current_project_path);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(project) = &self.previous_project {
            eframe::set_value(storage, PREVIOUS_PROJECT_KEY, project);
        } else {
            storage.set_string(PREVIOUS_PROJECT_KEY, String::new());
        }
    }
}
