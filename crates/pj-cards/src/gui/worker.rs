//! Non-blocking async worker for `pj-cards`, generating in-memory preview PDFs
//! via `generate_pdf_bytes` (zero `/tmp` scratch files) and atomic exports via
//! `pj-storage`.

use std::path::PathBuf;
use std::sync::Arc;

use pj_calibration::CalibrationOptions;
use pj_flashcards::{
    CsvTable, Flashcard, FlashcardLayoutPlan, FlashcardOptions, generate_pdf_bytes,
    parse_pasted_table,
};
use pj_project::CardsProject;
use pj_runtime::{
    CommandEnvelope, DestinationId, RequestLane, RoutedCommand, UpdateSender, ViewerCommand,
    ViewerInstallPolicy, ViewerUpdate,
};
use pj_ui_kit::{SharedViewerBackend, ViewerBackend, handle_viewer_command};
use tokio::sync::Mutex;

#[derive(Clone)]
pub enum CardsCommand {
    /// Load and parse a CSV/TSV file from disk.
    LoadCsvFile {
        path: PathBuf,
        has_headers: bool,
        revision: u64,
    },
    /// Render in-memory preview PDF bytes for `cards` + `options`.
    RenderPreview {
        cards: Arc<Vec<Flashcard>>,
        options: FlashcardOptions,
        revision: u64,
    },
    /// Export full deck PDF atomically to `output_path`.
    ExportPdf {
        cards: Arc<Vec<Flashcard>>,
        options: FlashcardOptions,
        output_path: PathBuf,
        revision: u64,
    },
    /// Export 2-page duplex calibration/verification PDF.
    ExportCalibration {
        options: CalibrationOptions,
        output_path: PathBuf,
    },
    OpenProject {
        path: PathBuf,
    },
    SaveProject {
        path: PathBuf,
        project: CardsProject,
        revision: u64,
    },
    Viewer(ViewerCommand),
}

impl RoutedCommand for CardsCommand {
    fn job_lane(&self) -> (DestinationId, RequestLane, Option<u64>) {
        match self {
            Self::LoadCsvFile { revision, .. } => (
                DestinationId::Flashcards,
                RequestLane::Import,
                Some(*revision),
            ),
            Self::RenderPreview { revision, .. } => (
                DestinationId::Flashcards,
                RequestLane::Preview,
                Some(*revision),
            ),
            Self::ExportPdf { revision, .. } => (
                DestinationId::Flashcards,
                RequestLane::Export,
                Some(*revision),
            ),
            Self::ExportCalibration { .. } => {
                (DestinationId::Calibration, RequestLane::Export, None)
            }
            Self::OpenProject { .. } => (DestinationId::Project, RequestLane::Import, None),
            Self::SaveProject { .. } => (DestinationId::Project, RequestLane::Save, None),
            Self::Viewer(v) => v.job_lane(),
        }
    }
}

#[derive(Clone)]
pub enum CardsUpdate {
    CsvTableLoaded {
        table: CsvTable,
    },
    LayoutPlanned {
        plan: FlashcardLayoutPlan,
    },
    ExportFinished {
        path: PathBuf,
        sheet_count: usize,
    },
    Failed {
        message: String,
    },
    ProjectOpened {
        path: PathBuf,
        project: CardsProject,
    },
    ProjectSaved {
        path: PathBuf,
        revision: u64,
    },
    Viewer(ViewerUpdate),
}

pub fn spawn_worker(
    rt: &tokio::runtime::Handle,
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<CommandEnvelope<CardsCommand>>,
    update_tx: tokio::sync::mpsc::UnboundedSender<pj_runtime::UpdateEnvelope<CardsUpdate>>,
    ctx: egui::Context,
) {
    let viewer_backend: SharedViewerBackend = Arc::new(Mutex::new(ViewerBackend::new()));

    rt.spawn(async move {
        while let Some(envelope) = cmd_rx.recv().await {
            if !envelope.should_execute() {
                continue;
            }
            let sender = UpdateSender::for_job(&envelope, update_tx.clone());
            let vb = viewer_backend.clone();
            let repaint_ctx = ctx.clone();

            tokio::spawn(async move {
                dispatch(envelope.command, &vb, &sender).await;
                repaint_ctx.request_repaint();
            });
        }
    });
}

async fn dispatch(
    cmd: CardsCommand,
    viewer_backend: &SharedViewerBackend,
    update_tx: &UpdateSender<CardsUpdate>,
) {
    match cmd {
        CardsCommand::LoadCsvFile {
            path, has_headers, ..
        } => {
            let p = path.clone();
            let res = tokio::task::spawn_blocking(move || -> anyhow::Result<CsvTable> {
                let raw = std::fs::read_to_string(&p)?;
                let (table, _) = parse_pasted_table(&raw, has_headers);
                Ok(table)
            })
            .await;

            match res {
                Ok(Ok(table)) => {
                    let _ = update_tx.send_if_current(CardsUpdate::CsvTableLoaded { table });
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send_if_current(CardsUpdate::Failed {
                        message: format!("Could not load CSV {}: {err}", path.display()),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send_if_current(CardsUpdate::Failed {
                        message: format!("CSV reader panicked: {err}"),
                    });
                }
            }
        }
        CardsCommand::RenderPreview { cards, options, .. } => {
            let plan = options.plan_layout(cards.len());
            let _ = update_tx.send_if_current(CardsUpdate::LayoutPlanned { plan });
            if cards.is_empty() || !update_tx.should_execute() {
                return;
            }
            let res =
                tokio::task::spawn_blocking(move || generate_pdf_bytes(&cards, &options)).await;
            match res {
                Ok(Ok(pdf_bytes)) if update_tx.should_execute() => {
                    handle_viewer_command(
                        ViewerCommand::LoadBytes {
                            pdf_bytes,
                            install_policy: ViewerInstallPolicy::PreserveLogicalLocation,
                        },
                        viewer_backend,
                        update_tx,
                        CardsUpdate::Viewer,
                    )
                    .await;
                }
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    let _ = update_tx.send_if_current(CardsUpdate::Failed {
                        message: format!("Preview generation failed: {err}"),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send_if_current(CardsUpdate::Failed {
                        message: format!("Preview task failed: {err}"),
                    });
                }
            }
        }
        CardsCommand::ExportPdf {
            cards,
            options,
            output_path,
            ..
        } => {
            let out_p = output_path.clone();
            let res = tokio::task::spawn_blocking(move || -> anyhow::Result<usize> {
                let plan = options.plan_layout(cards.len());
                let bytes = generate_pdf_bytes(&cards, &options)?;
                pj_storage::write_atomic(&out_p, &bytes)?;
                Ok(plan.sheet_count)
            })
            .await;
            match res {
                Ok(Ok(sheet_count)) => {
                    let _ = update_tx.send(CardsUpdate::ExportFinished {
                        path: output_path,
                        sheet_count,
                    });
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send(CardsUpdate::Failed {
                        message: format!("Export failed: {err}"),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send(CardsUpdate::Failed {
                        message: format!("Export task failed: {err}"),
                    });
                }
            }
        }
        CardsCommand::ExportCalibration {
            options,
            output_path,
        } => {
            let out_p = output_path.clone();
            let res = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
                let mut doc = pj_calibration::generate_calibration_pdf(&options)?;
                pj_storage::atomic_write(&out_p, |f| doc.save_to(f))?;
                Ok(())
            })
            .await;
            match res {
                Ok(Ok(())) => {
                    let _ = update_tx.send(CardsUpdate::ExportFinished {
                        path: output_path,
                        sheet_count: 1,
                    });
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send(CardsUpdate::Failed {
                        message: format!("Calibration export failed: {err}"),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send(CardsUpdate::Failed {
                        message: format!("Calibration task failed: {err}"),
                    });
                }
            }
        }
        CardsCommand::OpenProject { path } => {
            let p = path.clone();
            match tokio::task::spawn_blocking(move || pj_project::read_cards_project(&p)).await {
                Ok(Ok(project)) => {
                    let _ = update_tx.send(CardsUpdate::ProjectOpened { path, project });
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send(CardsUpdate::Failed {
                        message: format!("Could not open project: {err}"),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send(CardsUpdate::Failed {
                        message: format!("Project reader panicked: {err}"),
                    });
                }
            }
        }
        CardsCommand::SaveProject {
            path,
            project,
            revision,
        } => {
            let p = path.clone();
            match tokio::task::spawn_blocking(move || pj_project::write_cards_project(&p, &project))
                .await
            {
                Ok(Ok(())) => {
                    let _ = update_tx.send(CardsUpdate::ProjectSaved { path, revision });
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send(CardsUpdate::Failed {
                        message: format!("Could not save project: {err}"),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send(CardsUpdate::Failed {
                        message: format!("Project save panicked: {err}"),
                    });
                }
            }
        }
        CardsCommand::Viewer(vcmd) => {
            handle_viewer_command(vcmd, viewer_backend, update_tx, CardsUpdate::Viewer).await;
        }
    }
}
