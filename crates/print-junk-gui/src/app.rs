use eframe::egui;
#[cfg(not(target_arch = "wasm32"))]
use pdf_async_runtime::{ImpositionJobOptions, TypesetCommand, TypesetUpdate};
use pdf_async_runtime::{PdfCommand, PdfUpdate};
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

        let startup = cc
            .storage
            .and_then(|s| eframe::get_value::<StartupSettings>(s, STARTUP_KEY))
            .unwrap_or_default();

        let current_project_path = cc
            .storage
            .and_then(|s| eframe::get_value::<PathBuf>(s, CURRENT_PROJECT_KEY));
        let previous_result = cc
            .storage
            .and_then(|s| s.get_string(PREVIOUS_PROJECT_KEY))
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

        let startup = cc
            .storage
            .and_then(|s| eframe::get_value::<StartupSettings>(s, STARTUP_KEY))
            .unwrap_or_default();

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

    /// Restore the auto-persisted project from eframe storage on launch.
    #[cfg(not(target_arch = "wasm32"))]
    fn begin_project_session(&mut self) {
        let documents: Vec<_> = self
            .preview_viewers_mut()
            .into_iter()
            .filter_map(|viewer| viewer.take().map(|viewer| viewer.current_doc_id()))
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
                "Legacy project loaded: flashcard and typesetting settings were retained, but imposition settings were reset because professional finished-size and bleed choices require explicit review"
            );
            ImpositionJobOptions::default()
        } else {
            project.impose
        };
        self.impose_state.migration_notice = legacy.then(|| "This legacy project’s flashcard and typesetting settings were retained. Imposition settings were reset because finished-size and bleed choices now require explicit review.".to_string());
        self.impose_state.invalidate_preview();
        let _ = self.command_tx.send(PdfCommand::ImposeCalculateStats {
            revision: self.impose_state.preview_revision,
            options: self.impose_state.options.clone(),
        });

        // Typesetting: settings + re-enumerate fonts + re-load the source file.
        let available_fonts = std::mem::take(&mut self.typesetting_state.available_fonts);
        self.typesetting_state = project.typesetting.into();
        self.typesetting_state.available_fonts = available_fonts;
        if let Some(session) = &self.typesetting_state.publication {
            self.typesetting_state.importing = true;
            self.typesetting_state.publication_request_id = self
                .typesetting_state
                .publication_request_id
                .wrapping_add(1);
            let source_bytes =
                (!session.source_bytes.is_empty()).then(|| session.source_bytes.clone());
            let _ = self
                .command_tx
                .send(PdfCommand::Typeset(TypesetCommand::Import {
                    request_id: self.typesetting_state.publication_request_id,
                    source: session.source.clone(),
                    source_bytes,
                    config: self.typesetting_state.config.clone(),
                    style_mode: session.style_mode,
                    experimental_fixed_layout: session.experimental_fixed_layout,
                }));
        } else if let Some(import) = &self.typesetting_state.import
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
        let dropped: Vec<_> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        for path in dropped {
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
            match self.mode {
                Mode::Impose
                    if ext == "pdf" && !self.impose_state.options.input_files.contains(&path) =>
                {
                    log::info!("Adding PDF to impose inputs: {}", path.display());
                    self.impose_state.options.input_files.push(path);
                    self.impose_state.invalidate_preview();
                }
                Mode::Flashcards if ext == "csv" => {
                    log::info!("Loading CSV: {}", path.display());
                    self.flashcard_state.csv_path = path.display().to_string();
                    self.flashcard_state.csv_has_headers = true;
                    let _ = self.command_tx.send(PdfCommand::FlashcardsLoadCsv {
                        input_path: path,
                        has_headers: true,
                    });
                }
                Mode::Flashcards if ext == "json" => {
                    log::info!("Loading flashcard layout/deck: {}", path.display());
                    let _ = self
                        .command_tx
                        .send(PdfCommand::FlashcardsLoadConfig { path });
                }
                #[cfg(not(target_arch = "wasm32"))]
                Mode::Typesetting
                    if matches!(
                        ext,
                        "md" | "markdown"
                            | "mdown"
                            | "mkd"
                            | "txt"
                            | "text"
                            | "html"
                            | "htm"
                            | "xhtml"
                    ) =>
                {
                    log::info!("Loading typesetting source: {}", path.display());
                    self.typesetting_state
                        .load_source_file(path, &self.command_tx);
                }
                _ if ext == "pdf" => {
                    log::info!("Loading PDF: {}", path.display());
                    let _ = self.command_tx.send(PdfCommand::ViewerLoad { path });
                }
                _ => {}
            }
        }

        // Global keyboard shortcuts: Cmd+O (open), Cmd+S (Save), Cmd+Shift+S
        // (Save As). Consuming the save shortcuts here matches them exactly, so
        // Cmd+S and Cmd+Shift+S never both fire on one press.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let cmd_o = ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::O));
            let save = ctx.input_mut(|i| i.consume_shortcut(&SAVE_SHORTCUT));
            let save_as = ctx.input_mut(|i| i.consume_shortcut(&SAVE_AS_SHORTCUT));

            if cmd_o {
                match self.mode {
                    Mode::Viewer => {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("PDF", &["pdf"])
                            .pick_file()
                        {
                            log::info!("Loading PDF: {}", path.display());
                            let _ = self.command_tx.send(PdfCommand::ViewerLoad { path });
                        }
                    }
                    Mode::Impose => {
                        if let Some(paths) = rfd::FileDialog::new()
                            .add_filter("PDF", &["pdf"])
                            .pick_files()
                        {
                            for path in paths {
                                if !self.impose_state.options.input_files.contains(&path) {
                                    self.impose_state.options.input_files.push(path);
                                    self.impose_state.invalidate_preview();
                                }
                            }
                        }
                    }
                    Mode::Flashcards => {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("CSV", &["csv"])
                            .pick_file()
                        {
                            self.flashcard_state.csv_path = path.display().to_string();
                            self.flashcard_state.csv_has_headers = true;
                            log::info!("Loading CSV: {}", path.display());
                            let _ = self.command_tx.send(PdfCommand::FlashcardsLoadCsv {
                                input_path: path,
                                has_headers: true,
                            });
                        }
                    }
                    Mode::Typesetting => {
                        self.typesetting_state.open_file_dialog(&self.command_tx);
                    }
                }
            }

            // Save re-saves the open project in place (or prompts if none);
            // Save As always prompts. PDF export lives on each mode's "Save PDF…"
            // button, separate from the project file.
            if save {
                self.save_project();
            }
            if save_as {
                self.save_project_dialog();
            }
        }

        // Process all pending updates from worker
        self.progress
            .retain(|context, _| self.command_tx.accepts(*context));
        while let Ok(envelope) = self.update_rx.try_recv() {
            let context = envelope.context;
            let update = envelope.update;
            if !self.command_tx.accepts(context) {
                if let PdfUpdate::ViewerLoaded { doc_id, .. } = update {
                    let _ = self.command_tx.send(PdfCommand::ViewerClose { doc_id });
                }
                continue;
            }
            match update {
                PdfUpdate::JobFinished => {
                    self.progress.remove(&context);
                    match (context.destination, context.lane) {
                        (
                            pdf_async_runtime::DestinationId::Imposition,
                            pdf_async_runtime::RequestLane::Preview,
                        ) => self.impose_state.preview_generation = None,
                        #[cfg(not(target_arch = "wasm32"))]
                        (
                            pdf_async_runtime::DestinationId::Typesetting,
                            pdf_async_runtime::RequestLane::Preview,
                        ) => self.typesetting_state.preview_rendering = false,
                        #[cfg(not(target_arch = "wasm32"))]
                        (
                            pdf_async_runtime::DestinationId::Typesetting,
                            pdf_async_runtime::RequestLane::Import,
                        ) => self.typesetting_state.importing = false,
                        #[cfg(not(target_arch = "wasm32"))]
                        (pdf_async_runtime::DestinationId::FocusProof, _) => {
                            self.typesetting_state.focus_preview_rendering = false;
                        }
                        _ => {}
                    }
                }
                PdfUpdate::Progress {
                    operation,
                    current,
                    total,
                } => {
                    self.progress.insert(
                        context,
                        ProgressState {
                            operation,
                            current,
                            total,
                        },
                    );
                }
                PdfUpdate::FlashcardsTableLoaded { table, warnings } => {
                    log::info!(
                        "Loaded {} row(s), {} column(s) from CSV",
                        table.rows.len(),
                        table.columns.len()
                    );
                    self.flashcard_state.set_table(table, warnings);
                }
                PdfUpdate::FlashcardsComplete { path, card_count } => {
                    log::info!("Generated {} flashcards → {}", card_count, path.display());

                    // Load preview if it's a temp file
                    if path.starts_with(std::env::temp_dir()) {
                        let _ = self
                            .command_tx
                            .followup(context, PdfCommand::ViewerLoad { path });
                    }
                }
                PdfUpdate::FlashcardsConfigLoaded { options, cards } => {
                    self.flashcard_state.apply_options(&options);
                    if let Some(cards) = cards {
                        log::info!("Loaded deck with {} cards", cards.len());
                        self.flashcard_state.cards = cards;
                        // A deck supplies finished cards — no source table to map.
                        self.flashcard_state.csv_table = None;
                        self.flashcard_state.csv_path.clear();
                        self.flashcard_state.paste_text.clear();
                        self.flashcard_state.load_warnings.clear();
                    } else {
                        log::info!("Applied layout template");
                    }
                    self.flashcard_state.needs_regeneration = true;
                }
                PdfUpdate::ImposeLoaded { doc_id, page_count } => {
                    log::info!("Loaded PDF with {page_count} pages (ID: {doc_id:?})");
                }
                PdfUpdate::ImposeComplete { path } => {
                    log::info!("Imposed PDF → {}", path.display());
                }
                PdfUpdate::ImposePreviewGenerated {
                    pdf_bytes,
                    page_count,
                    revision,
                } => {
                    log::info!("Preview generated with {page_count} printer pages");
                    if revision == self.impose_state.preview_revision {
                        self.impose_state.needs_regeneration = false;
                        // Load the preview bytes into the viewer (no disk round-trip)
                        if !pdf_bytes.is_empty() {
                            let _ = self.command_tx.followup(
                                context,
                                PdfCommand::ViewerLoadBytes {
                                    pdf_bytes,
                                    page_count,
                                },
                            );
                        }
                    } else {
                        log::info!("Discarding preview for superseded imposition settings");
                    }
                }
                PdfUpdate::ImposePreviewFinished { revision } => {
                    if self.impose_state.preview_generation == Some(revision) {
                        self.impose_state.preview_generation = None;
                    }
                }
                PdfUpdate::ImposeConfigLoaded { options } => {
                    log::info!("Configuration loaded");
                    self.impose_state.options = options.clone();
                    self.impose_state.invalidate_preview();

                    // Recalculate stats with new options
                    let _ = self.command_tx.send(PdfCommand::ImposeCalculateStats {
                        options,
                        revision: self.impose_state.preview_revision,
                    });
                }
                PdfUpdate::ImposePlanAnalyzed { plan } => {
                    if !matches!(
                        context.lane,
                        pdf_async_runtime::RequestLane::Preview
                            | pdf_async_runtime::RequestLane::Analysis
                    ) || context.revision.0 != self.impose_state.preview_revision
                    {
                        continue;
                    }
                    self.impose_state.preflight_issues.clone_from(&plan.issues);
                    self.impose_state.plan = Some(*plan);
                }
                #[cfg(not(target_arch = "wasm32"))]
                PdfUpdate::Typeset(update) => match update {
                    TypesetUpdate::Imported {
                        request_id,
                        fallback_findings,
                        source,
                        source_bytes,
                        publication,
                        style_mode,
                        diagnostics,
                        anchors,
                        page_labels,
                        pdf_bytes,
                        page_count,
                    } => {
                        self.typesetting_state.importing = false;
                        self.typesetting_state.preview_rendering = false;
                        self.typesetting_state.preview_rendered_revision = request_id;
                        self.typesetting_state.import_error = None;
                        self.typesetting_state.preview_page_count = page_count;
                        self.typesetting_state.preview_anchors = anchors;
                        self.typesetting_state.preview_page_labels = page_labels;
                        self.typesetting_state.import = None;
                        let experimental_fixed_layout = self
                            .typesetting_state
                            .publication
                            .as_ref()
                            .filter(|session| session.source == source)
                            .is_some_and(|session| session.experimental_fixed_layout);
                        let accepted_fallbacks = self
                            .typesetting_state
                            .publication
                            .as_ref()
                            .filter(|session| session.source == source)
                            .map(|session| session.accepted_fallbacks.clone())
                            .unwrap_or_default();
                        self.typesetting_state.publication =
                            Some(crate::views::PublicationSession {
                                source,
                                style_mode,
                                experimental_fixed_layout,
                                overrides: std::collections::HashMap::new(),
                                diagnostics,
                                fallback_findings,
                                accepted_fallbacks,
                                source_bytes,
                                publication: Some(publication),
                            });
                        if let Some(publication) = self
                            .typesetting_state
                            .publication
                            .as_ref()
                            .and_then(|session| session.publication.as_deref())
                        {
                            let reconciled =
                                self.typesetting_state.edit_plan.reconciled_for(publication);
                            if reconciled != self.typesetting_state.edit_plan {
                                self.typesetting_state.edit_plan = reconciled;
                                self.typesetting_state.needs_regeneration = true;
                            }
                            self.typesetting_state.structure_suggestions =
                                pj_document::analyze_structure(publication);
                        }
                        if !self.typesetting_state.edit_plan.operations.is_empty() {
                            self.typesetting_state.needs_regeneration = true;
                            self.typesetting_state.preview_rendered_revision = 0;
                            self.typesetting_state.last_full_preview_pdf = None;
                            self.typesetting_state.last_full_preview_context = None;
                            self.typesetting_state.preview_anchors.clear();
                            continue;
                        }
                        self.typesetting_state.last_full_preview_page_count = page_count;
                        self.typesetting_state.last_full_preview_pdf =
                            (!pdf_bytes.is_empty()).then(|| pdf_bytes.clone());
                        self.typesetting_state.last_full_preview_context = Some(context);
                        if !pdf_bytes.is_empty() {
                            let _ = self.command_tx.followup(
                                context,
                                PdfCommand::ViewerLoadBytes {
                                    pdf_bytes,
                                    page_count,
                                },
                            );
                        }
                    }
                    TypesetUpdate::Rendered {
                        request_id,
                        fallback_findings,
                        diagnostics,
                        anchors,
                        page_labels,
                        pdf_bytes,
                        page_count,
                    } => {
                        self.typesetting_state.preview_rendering = false;
                        self.typesetting_state.preview_rendered_revision = request_id;
                        if let Some(session) = self.typesetting_state.publication.as_mut() {
                            session.diagnostics = diagnostics;
                            session.fallback_findings = fallback_findings;
                        }
                        self.typesetting_state.preview_page_count = page_count;
                        self.typesetting_state.preview_anchors = anchors;
                        self.typesetting_state.preview_page_labels = page_labels;
                        self.typesetting_state.last_full_preview_page_count = page_count;
                        self.typesetting_state.last_full_preview_pdf = Some(pdf_bytes.clone());
                        self.typesetting_state.last_full_preview_context = Some(context);
                        if self.typesetting_state.focused_preview.is_none() {
                            let _ = self.command_tx.followup(
                                context,
                                PdfCommand::ViewerLoadBytes {
                                    pdf_bytes,
                                    page_count,
                                },
                            );
                        }
                    }
                    TypesetUpdate::Failed {
                        request_id: _,
                        diagnostics,
                    } => {
                        self.typesetting_state.preview_rendering = false;
                        if let Some(session) = self.typesetting_state.publication.as_mut() {
                            session.diagnostics = diagnostics;
                        }
                    }
                    TypesetUpdate::FocusRendered {
                        request_id,
                        focus,
                        pdf_bytes,
                        page_count,
                        focus_page,
                    } => {
                        if request_id != self.typesetting_state.focus_preview_request_id {
                            continue;
                        }
                        self.typesetting_state.focus_preview_rendering = false;
                        self.typesetting_state.focus_preview_error = None;
                        if let Some(preview) = self.typesetting_state.focused_preview.as_mut()
                            && preview.focus == focus
                        {
                            preview.page_count = page_count;
                            self.typesetting_state.pending_preview_page = Some(focus_page);
                            let _ = self.command_tx.followup(
                                context,
                                PdfCommand::ViewerLoadBytes {
                                    pdf_bytes,
                                    page_count,
                                },
                            );
                        }
                    }
                    TypesetUpdate::FocusFailed {
                        request_id,
                        focus,
                        message,
                    } => {
                        if request_id != self.typesetting_state.focus_preview_request_id {
                            continue;
                        }
                        self.typesetting_state.focus_preview_rendering = false;
                        if self
                            .typesetting_state
                            .focused_preview
                            .as_ref()
                            .is_some_and(|preview| preview.focus == focus)
                        {
                            self.typesetting_state.focus_preview_error = Some(message);
                        }
                    }
                },
                #[cfg(not(target_arch = "wasm32"))]
                PdfUpdate::TypesetEditableLoaded { path, text } => {
                    if self.typesetting_state.source_path.as_ref() == Some(&path) {
                        if self.typesetting_state.source_text.is_empty() {
                            self.typesetting_state.source_text = text;
                            self.typesetting_state.needs_regeneration = true;
                        } else {
                            self.operation_error = Some("Editable text changed while its source was loading. Your edits were retained.".into());
                        }
                    }
                }
                #[cfg(not(target_arch = "wasm32"))]
                PdfUpdate::TypesetPreviewGenerated {
                    pdf_bytes,
                    page_count,
                } => {
                    self.typesetting_state.preview_page_count = page_count;
                    // Reuse the shared viewer pipeline (preserves scroll/page/zoom).
                    let _ = self.command_tx.followup(
                        context,
                        PdfCommand::ViewerLoadBytes {
                            pdf_bytes,
                            page_count,
                        },
                    );
                }
                #[cfg(not(target_arch = "wasm32"))]
                PdfUpdate::TypesetImported {
                    pdf_bytes,
                    page_count,
                    source,
                    payload,
                    kind,
                    raw_assets,
                    body,
                    assets,
                    outline,
                    title,
                    stats,
                    conversion,
                    asset_report,
                } => {
                    self.typesetting_state.importing = false;
                    self.typesetting_state.import_error = None;
                    self.typesetting_state.preview_page_count = page_count;
                    self.typesetting_state.publication = None;
                    // Mirror the worker's title defaulting (the preview was compiled
                    // with it), so the Document section shows the effective title and
                    // later recompiles agree with what's on screen.
                    if self.typesetting_state.config.doc_title.trim().is_empty()
                        && let Some(t) = &title
                    {
                        self.typesetting_state.config.doc_title.clone_from(t);
                    }
                    // Cache the raw payload (persisted) plus the converted artifact
                    // (in-memory) for cheap recompiles on settings changes.
                    // Re-importing the same source (the assets-retry path) keeps
                    // its section overrides — the stable ids still match.
                    let overrides = self
                        .typesetting_state
                        .import
                        .take()
                        .filter(|s| s.source == source)
                        .map(|s| s.overrides)
                        .unwrap_or_default();
                    self.typesetting_state.import = Some(crate::views::ImportSession {
                        source,
                        payload,
                        kind,
                        raw_assets,
                        overrides,
                        asset_report: Some(asset_report),
                        converted: Some(crate::views::ConvertedImport {
                            body,
                            assets,
                            outline,
                            title,
                            stats,
                            conversion,
                        }),
                        reconvert_requested: true,
                    });
                    let _ = self.command_tx.followup(
                        context,
                        PdfCommand::ViewerLoadBytes {
                            pdf_bytes,
                            page_count,
                        },
                    );
                }
                #[cfg(not(target_arch = "wasm32"))]
                PdfUpdate::TypesetReconverted {
                    pdf_bytes,
                    page_count,
                    body,
                    assets,
                    outline,
                    title,
                    stats,
                    conversion,
                } => {
                    self.typesetting_state.preview_page_count = page_count;
                    if let Some(import) = self.typesetting_state.import.as_mut() {
                        import.converted = Some(crate::views::ConvertedImport {
                            body,
                            assets,
                            outline,
                            title,
                            stats,
                            conversion,
                        });
                    }
                    let _ = self.command_tx.followup(
                        context,
                        PdfCommand::ViewerLoadBytes {
                            pdf_bytes,
                            page_count,
                        },
                    );
                }
                #[cfg(not(target_arch = "wasm32"))]
                PdfUpdate::TypesetComplete { path } => {
                    log::info!("Typeset PDF → {}", path.display());
                }
                #[cfg(not(target_arch = "wasm32"))]
                PdfUpdate::TypesetReadyForImpose { path } => {
                    log::info!("Sending typeset PDF to Impose: {}", path.display());
                    if !self.impose_state.options.input_files.contains(&path) {
                        self.impose_state.options.input_files.push(path);
                        self.impose_state.invalidate_preview();
                    }
                    self.mode = Mode::Impose;
                }
                PdfUpdate::Error { message } => {
                    log::error!("Error: {message}");
                    self.operation_error = Some(message.clone());
                    // Surface an error during an import attempt next to the field.
                    #[cfg(not(target_arch = "wasm32"))]
                    if context.destination == pdf_async_runtime::DestinationId::Typesetting
                        && context.lane == pdf_async_runtime::RequestLane::Import
                    {
                        self.typesetting_state.import_error = Some(message.clone());
                    }
                }
                PdfUpdate::ViewerLoaded { doc_id, page_count } => {
                    use pdf_async_runtime::DestinationId;
                    if !self.command_tx.accepts_viewer(context) {
                        let _ = self.command_tx.send(PdfCommand::ViewerClose { doc_id });
                        continue;
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    if (context.destination == DestinationId::FocusProof
                        && (self.typesetting_state.focused_preview.is_none()
                            || context.revision.0
                                != self.typesetting_state.focus_preview_request_id))
                        || (context.destination == DestinationId::Typesetting
                            && self.typesetting_state.focused_preview.is_some())
                    {
                        let _ = self.command_tx.send(PdfCommand::ViewerClose { doc_id });
                        continue;
                    }
                    let is_standalone_viewer = context.destination == DestinationId::Viewer;
                    #[cfg(not(target_arch = "wasm32"))]
                    let pending_typeset_page = if matches!(
                        context.destination,
                        DestinationId::Typesetting | DestinationId::FocusProof
                    ) {
                        self.typesetting_state.pending_preview_page.take()
                    } else {
                        None
                    };
                    // Cloned up front so we can hand it to a new ViewerState without
                    // a second borrow of `self` while `viewer_ref` is held.
                    let command_tx = self.command_tx.clone();

                    // Get the relevant viewer for the active mode
                    let viewer_ref = match context.destination {
                        DestinationId::Flashcards => &mut self.flashcard_state.preview_viewer,
                        DestinationId::Imposition => &mut self.impose_state.preview_viewer,
                        #[cfg(not(target_arch = "wasm32"))]
                        DestinationId::Typesetting | DestinationId::FocusProof => {
                            &mut self.typesetting_state.preview_viewer
                        }
                        // Typesetting can't run on wasm, so it never loads a preview;
                        // map to the standalone viewer to keep the match exhaustive.
                        _ => &mut self.viewer_state,
                    };

                    // Point the viewer at the new document, preserving page position
                    // in place where one already exists. The first render is driven
                    // by the DocView widget itself (its fire-and-forget request), so
                    // there's nothing to kick off here.
                    let old_doc_id = if let Some(existing) = viewer_ref {
                        Some(existing.update_for_new_document(doc_id, page_count))
                    } else {
                        *viewer_ref = Some(ViewerState::new(
                            doc_id,
                            page_count,
                            is_standalone_viewer,
                            command_tx,
                        ));
                        None
                    };

                    // Free the replaced document from worker memory.
                    if let Some(old_id) = old_doc_id {
                        let _ = self
                            .command_tx
                            .send(PdfCommand::ViewerClose { doc_id: old_id });
                    }

                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(page_index) = pending_typeset_page
                        && let Some(viewer) = viewer_ref.as_mut()
                    {
                        viewer.navigate_to_page(page_index);
                    }

                    log::info!("Loaded PDF with {page_count} pages");
                }
                PdfUpdate::ViewerPageRendered {
                    doc_id,
                    page_index,
                    rgba_data,
                    width,
                    height,
                    zoom_level,
                    page_width_pts,
                    page_height_pts,
                } => {
                    // Hand the decoded page to whichever viewer owns this document
                    // (main viewer or an embedded preview). DocView builds the
                    // texture itself, so we only store the bitmap. At most one
                    // viewer matches a given doc_id.
                    let size_pts = (page_width_pts, page_height_pts);
                    if let Some(state) = &mut self.viewer_state
                        && state.current_doc_id() == doc_id
                    {
                        state.set_rendered_page(
                            page_index,
                            width,
                            height,
                            rgba_data.clone(),
                            size_pts,
                        );
                    }
                    for preview in self.preview_viewers_mut() {
                        if let Some(state) = preview
                            && state.current_doc_id() == doc_id
                        {
                            state.set_rendered_page(
                                page_index,
                                width,
                                height,
                                rgba_data.clone(),
                                size_pts,
                            );
                        }
                    }

                    // Prefetch adjacent pages for faster navigation
                    let total_pages = self
                        .viewer_state
                        .as_ref()
                        .map(ViewerState::total_pages)
                        .or_else(|| {
                            self.flashcard_state
                                .preview_viewer
                                .as_ref()
                                .map(ViewerState::total_pages)
                        })
                        .or_else(|| {
                            self.impose_state
                                .preview_viewer
                                .as_ref()
                                .map(ViewerState::total_pages)
                        })
                        .unwrap_or(0);

                    let mut prefetch_pages = Vec::new();
                    if page_index > 0 {
                        prefetch_pages.push(page_index - 1);
                    }
                    if page_index + 1 < total_pages {
                        prefetch_pages.push(page_index + 1);
                    }
                    // Also prefetch 2 pages ahead for smoother forward navigation
                    if page_index + 2 < total_pages {
                        prefetch_pages.push(page_index + 2);
                    }

                    if !prefetch_pages.is_empty() {
                        let _ = self.command_tx.send(PdfCommand::ViewerPrefetchPages {
                            doc_id,
                            page_indices: prefetch_pages,
                            zoom_level,
                        });
                    }
                }
                PdfUpdate::ViewerClosed { doc_id } => {
                    // Only clear if the closed doc_id matches the current one
                    // (stale close events arrive when old documents are replaced)
                    if let Some(state) = &self.viewer_state
                        && state.current_doc_id() == doc_id
                    {
                        self.viewer_state = None;
                        log::info!("Closed PDF");
                    }
                    for preview in self.preview_viewers_mut() {
                        if preview
                            .as_ref()
                            .is_some_and(|s| s.current_doc_id() == doc_id)
                        {
                            *preview = None;
                        }
                    }
                }
            }
        }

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

        #[cfg(not(target_arch = "wasm32"))]
        let home_info = self.home_project_info();
        let mut home_action = None;
        egui::CentralPanel::default().show_inside(ui, |ui| {
            if self.show_startup {
                #[cfg(not(target_arch = "wasm32"))]
                {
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
                        ui.label("Typesetting is only available in the desktop app.");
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
        {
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
        // Remember which `.pjproj` is being edited so Cmd+S re-saves it.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = &self.current_project_path {
            eframe::set_value(storage, CURRENT_PROJECT_KEY, path);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(project) = &self.previous_project {
            eframe::set_value(storage, PREVIOUS_PROJECT_KEY, project);
        }
    }
}
