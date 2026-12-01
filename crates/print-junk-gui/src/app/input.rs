use eframe::egui;
use pdf_async_runtime::PdfCommand;

use super::{Mode, PrintJunkApp};
#[cfg(not(target_arch = "wasm32"))]
use super::{OPEN_SHORTCUT, SAVE_AS_SHORTCUT, SAVE_SHORTCUT};

impl PrintJunkApp {
    pub(super) fn handle_input_and_shortcuts(&mut self, ctx: &egui::Context) {
        let dropped: Vec<_> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        for path in dropped {
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .map_or_default(str::to_ascii_lowercase);
            #[cfg(not(target_arch = "wasm32"))]
            if ext == "pjproj" {
                log::info!("Opening dropped project: {}", path.display());
                self.open_project_path(path);
                self.show_startup = false;
                continue;
            }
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
                Mode::Typesetting if pdf_typeset::classify_source_extension(&ext).is_some() => {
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
            let cmd_o = !ctx.egui_wants_keyboard_input()
                && !self.show_startup
                && ctx.input_mut(|i| i.consume_shortcut(&OPEN_SHORTCUT));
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
    }
}
