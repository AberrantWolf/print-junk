//! Non-blocking async worker for `pj-impose`, coordinated through `pj-runtime`.
//!
//! Planning (`analyze_imposition_job`) publishes `ImposeUpdate::PlanReady`
//! immediately so preflight cards, signature schedules, book dummy diagrams,
//! and vector overlays respond in milliseconds, before in-memory preview
//! rasterization finishes. Exports run on `RequestLane::Export` and are never
//! coalesced or blocked on preview rendering.

use std::path::PathBuf;
use std::sync::Arc;

use pj_calibration::CalibrationOptions;
use pj_imposition::{
    ExportScope, ImpositionJobOptions, ImpositionPlan, PdfSourceSnapshot, RenderControl,
    analyze_imposition_job, apply_smart_load_defaults, load_multiple_pdfs, render_imposition,
    render_preview_bytes, scope_plan_outputs,
};
use pj_project::ImposeProject;
use pj_runtime::{
    CommandEnvelope, DestinationId, RequestLane, RoutedCommand, UpdateSender, ViewerCommand,
    ViewerInstallPolicy, ViewerUpdate,
};
use pj_ui_kit::{SharedViewerBackend, ViewerBackend, handle_viewer_command};
use tokio::sync::Mutex;

#[derive(Debug, Clone)]
pub enum ImposeCommand {
    /// Load (or reload) source PDFs from disk, optionally applying smart load
    /// defaults on first open, then immediately plan and render preview.
    LoadSources {
        job: ImpositionJobOptions,
        revision: u64,
        smart_defaults: bool,
    },
    /// Re-analyze and re-render preview against already-loaded snapshots.
    Replan {
        job: ImpositionJobOptions,
        revision: u64,
    },
    /// Export full-resolution imposed PDF(s) atomically to disk.
    ExportPdf {
        job: ImpositionJobOptions,
        scope: ExportScope,
        output_path: PathBuf,
        revision: u64,
    },
    /// Export a 2-page duplex calibration/verification PDF.
    ExportCalibration {
        options: CalibrationOptions,
        output_path: PathBuf,
    },
    /// Open a `.pjimpose` (or legacy `.pjproj` / `.json`) project off the UI thread.
    OpenProject { path: PathBuf },
    /// Save a `.pjimpose` project archive atomically off the UI thread.
    SaveProject {
        path: PathBuf,
        project: ImposeProject,
        revision: u64,
    },
    /// Delegated PDF viewer load/render/prefetch/close command.
    Viewer(ViewerCommand),
}

impl RoutedCommand for ImposeCommand {
    fn job_lane(&self) -> (DestinationId, RequestLane, Option<u64>) {
        match self {
            Self::LoadSources { revision, .. } | Self::Replan { revision, .. } => (
                DestinationId::Imposition,
                RequestLane::Preview,
                Some(*revision),
            ),
            Self::ExportPdf { revision, .. } => (
                DestinationId::Imposition,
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
pub enum ImposeUpdate {
    SourcesLoaded {
        snapshots: Arc<Vec<PdfSourceSnapshot>>,
        adapted_job: Option<ImpositionJobOptions>,
    },
    PlanReady {
        plan: Arc<ImpositionPlan>,
    },
    PlanFailed {
        message: String,
    },
    ExportFinished {
        paths: Vec<PathBuf>,
        physical_sheets: usize,
    },
    ExportFailed {
        message: String,
    },
    ProjectOpened {
        path: PathBuf,
        project: ImposeProject,
    },
    ProjectSaved {
        path: PathBuf,
        revision: u64,
    },
    ProjectFailed {
        message: String,
    },
    Viewer(ViewerUpdate),
}

type SharedSnapshots = Arc<Mutex<Arc<Vec<PdfSourceSnapshot>>>>;

pub fn spawn_worker(
    rt: &tokio::runtime::Handle,
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<CommandEnvelope<ImposeCommand>>,
    update_tx: tokio::sync::mpsc::UnboundedSender<pj_runtime::UpdateEnvelope<ImposeUpdate>>,
    ctx: egui::Context,
) {
    let viewer_backend: SharedViewerBackend = Arc::new(Mutex::new(ViewerBackend::new()));
    let snapshots: SharedSnapshots = Arc::new(Mutex::new(Arc::new(Vec::new())));

    rt.spawn(async move {
        while let Some(envelope) = cmd_rx.recv().await {
            if !envelope.should_execute() {
                continue;
            }
            let sender = UpdateSender::for_job(&envelope, update_tx.clone());
            let vb = viewer_backend.clone();
            let snaps = snapshots.clone();
            let repaint_ctx = ctx.clone();

            // Viewer page renders and exports run concurrently so rapid zooming
            // or exporting never waits behind another task.
            tokio::spawn(async move {
                dispatch_command(envelope.command, &vb, &snaps, &sender).await;
                repaint_ctx.request_repaint();
            });
        }
    });
}

async fn dispatch_command(
    command: ImposeCommand,
    viewer_backend: &SharedViewerBackend,
    shared_snapshots: &SharedSnapshots,
    update_tx: &UpdateSender<ImposeUpdate>,
) {
    match command {
        ImposeCommand::LoadSources {
            mut job,
            revision,
            smart_defaults,
        } => {
            if job.input_files.is_empty() {
                *shared_snapshots.lock().await = Arc::new(Vec::new());
                let _ = update_tx.send_if_current(ImposeUpdate::SourcesLoaded {
                    snapshots: Arc::new(Vec::new()),
                    adapted_job: None,
                });
                return;
            }
            match load_multiple_pdfs(&job.input_files).await {
                Ok(loaded) => {
                    job.sync_specs_len();
                    let mut adapted_job = None;
                    if smart_defaults {
                        let before = job.production.clone();
                        apply_smart_load_defaults(&loaded, &job.source_specs, &mut job.production);
                        if job.production != before {
                            adapted_job = Some(job.clone());
                        }
                    }
                    let arc_snaps = Arc::new(loaded);
                    *shared_snapshots.lock().await = arc_snaps.clone();
                    let _ = update_tx.send_if_current(ImposeUpdate::SourcesLoaded {
                        snapshots: arc_snaps.clone(),
                        adapted_job,
                    });
                    plan_and_render_preview(&arc_snaps, job, revision, viewer_backend, update_tx)
                        .await;
                }
                Err(err) => {
                    let _ = update_tx.send_if_current(ImposeUpdate::PlanFailed {
                        message: format!("Could not read source PDF: {err}"),
                    });
                }
            }
        }
        ImposeCommand::Replan { job, revision } => {
            let arc_snaps = shared_snapshots.lock().await.clone();
            if arc_snaps.is_empty() {
                return;
            }
            plan_and_render_preview(&arc_snaps, job, revision, viewer_backend, update_tx).await;
        }
        ImposeCommand::ExportPdf {
            job,
            scope,
            output_path,
            ..
        } => {
            let mut arc_snaps = shared_snapshots.lock().await.clone();
            if arc_snaps.len() != job.input_files.len() {
                match load_multiple_pdfs(&job.input_files).await {
                    Ok(fresh) => arc_snaps = Arc::new(fresh),
                    Err(err) => {
                        let _ = update_tx.send(ImposeUpdate::ExportFailed {
                            message: format!("Failed to load source PDFs for export: {err}"),
                        });
                        return;
                    }
                }
            }
            let res = tokio::task::spawn_blocking(move || -> anyhow::Result<(Vec<PathBuf>, usize)> {
                let full_plan = analyze_imposition_job(&arc_snaps, &job)?;
                if full_plan.has_blocking_errors() {
                    anyhow::bail!("Export blocked by preflight error. Resolve red blocker findings before exporting.");
                }
                let scoped = scope_plan_outputs(&full_plan, &scope)?;
                let sheets = scoped.statistics.physical_sheets;
                let rendered = render_imposition(&scoped, &RenderControl::never_cancelled())?;
                let paths = rendered.save(&output_path)?;
                Ok((paths, sheets))
            })
            .await;

            match res {
                Ok(Ok((paths, physical_sheets))) => {
                    let _ = update_tx.send(ImposeUpdate::ExportFinished {
                        paths,
                        physical_sheets,
                    });
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send(ImposeUpdate::ExportFailed {
                        message: err.to_string(),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send(ImposeUpdate::ExportFailed {
                        message: format!("Export task failed: {err}"),
                    });
                }
            }
        }
        ImposeCommand::ExportCalibration {
            options,
            output_path,
        } => {
            let res = tokio::task::spawn_blocking(move || -> anyhow::Result<PathBuf> {
                let mut doc = pj_calibration::generate_calibration_pdf(&options)?;
                pj_storage::atomic_write(&output_path, |file| doc.save_to(file))?;
                Ok(output_path)
            })
            .await;
            match res {
                Ok(Ok(path)) => {
                    let _ = update_tx.send(ImposeUpdate::ExportFinished {
                        paths: vec![path],
                        physical_sheets: 1,
                    });
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send(ImposeUpdate::ExportFailed {
                        message: format!("Calibration export failed: {err}"),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send(ImposeUpdate::ExportFailed {
                        message: format!("Calibration task failed: {err}"),
                    });
                }
            }
        }
        ImposeCommand::OpenProject { path } => {
            let p = path.clone();
            match tokio::task::spawn_blocking(move || pj_project::read_impose_project(&p)).await {
                Ok(Ok(project)) => {
                    let _ = update_tx.send(ImposeUpdate::ProjectOpened { path, project });
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send(ImposeUpdate::ProjectFailed {
                        message: format!("Could not open project {}: {err}", path.display()),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send(ImposeUpdate::ProjectFailed {
                        message: format!("Project reader task panicked: {err}"),
                    });
                }
            }
        }
        ImposeCommand::SaveProject {
            path,
            project,
            revision,
        } => {
            let p = path.clone();
            match tokio::task::spawn_blocking(move || {
                pj_project::write_impose_project(&p, &project)
            })
            .await
            {
                Ok(Ok(())) => {
                    let _ = update_tx.send(ImposeUpdate::ProjectSaved { path, revision });
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send(ImposeUpdate::ProjectFailed {
                        message: format!("Could not save project {}: {err}", path.display()),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send(ImposeUpdate::ProjectFailed {
                        message: format!("Project writer task panicked: {err}"),
                    });
                }
            }
        }
        ImposeCommand::Viewer(vcmd) => {
            handle_viewer_command(vcmd, viewer_backend, update_tx, ImposeUpdate::Viewer).await;
        }
    }
}

async fn plan_and_render_preview(
    snapshots: &Arc<Vec<PdfSourceSnapshot>>,
    job: ImpositionJobOptions,
    revision: u64,
    viewer_backend: &SharedViewerBackend,
    update_tx: &UpdateSender<ImposeUpdate>,
) {
    if !update_tx.should_execute() {
        return;
    }
    let snaps_for_plan = snapshots.clone();
    let plan_res =
        tokio::task::spawn_blocking(move || analyze_imposition_job(&snaps_for_plan, &job)).await;

    let plan = match plan_res {
        Ok(Ok(plan)) => Arc::new(plan),
        Ok(Err(err)) => {
            let _ = update_tx.send_if_current(ImposeUpdate::PlanFailed {
                message: err.to_string(),
            });
            return;
        }
        Err(err) => {
            let _ = update_tx.send_if_current(ImposeUpdate::PlanFailed {
                message: format!("Imposition planner failed: {err}"),
            });
            return;
        }
    };

    if !update_tx.should_execute() {
        return;
    }
    let _ = revision;
    let _ = update_tx.send_if_current(ImposeUpdate::PlanReady { plan: plan.clone() });

    // Even if there is a non-geometry preflight blocker (or if clean), render preview
    // whenever printer_pages exist and no geometry blocker prevented placement.
    if plan.printer_pages.is_empty() {
        return;
    }

    let plan_for_pdf = plan.clone();
    let preview_res = tokio::task::spawn_blocking(move || {
        render_preview_bytes(&plan_for_pdf, &RenderControl::never_cancelled())
    })
    .await;

    if let Ok(Ok(Some((pdf_bytes, _)))) = preview_res
        && update_tx.should_execute()
    {
        handle_viewer_command(
            ViewerCommand::LoadBytes {
                pdf_bytes,
                install_policy: ViewerInstallPolicy::PreserveLogicalLocation,
            },
            viewer_backend,
            update_tx,
            ImposeUpdate::Viewer,
        )
        .await;
    }
}
