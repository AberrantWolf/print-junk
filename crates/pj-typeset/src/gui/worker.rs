//! Non-blocking async worker for `pj-typeset`, separating expensive source
//! acquisition/preparation from fast template & outline-override recompilation.

use std::path::PathBuf;
use std::sync::Arc;

use pj_document::{CapturingResolver, MapResolver, NoAssets};
use pj_project::{ImportedSource, SectionOverrides, SharedAssets, TypesetProject};
use pj_runtime::{
    CommandEnvelope, DestinationId, RequestLane, RoutedCommand, UpdateSender, ViewerCommand,
    ViewerInstallPolicy, ViewerUpdate,
};
use pj_typesetting::{
    ConversionOptions, ImportStats, InputFormat, OutlineEntry, PreparedDocument, TypesetConfig,
    TypesetInput, assemble_body, compile_body_with_pages, prepare,
};
use pj_ui_kit::{
    SharedViewerBackend, ViewerBackend, handle_viewer_command, suite_ipc::open_in_impose,
};
use tokio::sync::Mutex;

use crate::presets::LocalDirResolver;

#[derive(Clone)]
pub enum TypesetCommand {
    /// Fetch a URL, `arXiv:...` paper, or local HTML/Markdown file via `pj-import`,
    /// prepare it, and compile the initial preview.
    AcquireImport {
        source: String,
        config: TypesetConfig,
        revision: u64,
    },
    /// Convert editable/local text into Typst body + outline, cache the prepared
    /// document, and compile preview under `config` + `overrides`.
    PrepareAndCompile {
        text: String,
        format: InputFormat,
        source_path: Option<PathBuf>,
        raw_assets: Option<SharedAssets>,
        overrides: SectionOverrides,
        config: TypesetConfig,
        reset_scroll: bool,
        revision: u64,
    },
    /// Fast path: apply `overrides` and `config` to the already-prepared document
    /// without re-parsing Markdown/HTML or re-fetching network assets.
    RecompileCached {
        overrides: SectionOverrides,
        config: TypesetConfig,
        revision: u64,
    },
    /// Compile and write the PDF atomically to `output_path`.
    ExportPdf {
        output_path: PathBuf,
        overrides: SectionOverrides,
        config: TypesetConfig,
        revision: u64,
    },
    /// Compile `<stem>.block.pdf` atomically and hand it off to `pj-impose`.
    OpenInImpose {
        staging_path: PathBuf,
        overrides: SectionOverrides,
        config: TypesetConfig,
        revision: u64,
    },
    OpenProject {
        path: PathBuf,
    },
    SaveProject {
        path: PathBuf,
        project: TypesetProject,
        revision: u64,
    },
    Viewer(ViewerCommand),
}

impl RoutedCommand for TypesetCommand {
    fn job_lane(&self) -> (DestinationId, RequestLane, Option<u64>) {
        match self {
            Self::AcquireImport { revision, .. } => (
                DestinationId::Typesetting,
                RequestLane::Import,
                Some(*revision),
            ),
            Self::PrepareAndCompile { revision, .. } | Self::RecompileCached { revision, .. } => (
                DestinationId::Typesetting,
                RequestLane::Preview,
                Some(*revision),
            ),
            Self::ExportPdf { revision, .. } | Self::OpenInImpose { revision, .. } => (
                DestinationId::Typesetting,
                RequestLane::Export,
                Some(*revision),
            ),
            Self::OpenProject { .. } => (DestinationId::Project, RequestLane::Import, None),
            Self::SaveProject { .. } => (DestinationId::Project, RequestLane::Save, None),
            Self::Viewer(v) => v.job_lane(),
        }
    }
}

#[derive(Clone)]
pub enum TypesetUpdate {
    ImportAcquired {
        imported: ImportedSource,
    },
    Prepared {
        outline: Vec<OutlineEntry>,
        stats: ImportStats,
    },
    Compiled {
        page_count: usize,
    },
    Failed {
        message: String,
    },
    ExportFinished {
        path: PathBuf,
        page_count: usize,
    },
    SentToImpose {
        path: PathBuf,
    },
    ProjectOpened {
        path: PathBuf,
        project: Box<TypesetProject>,
    },
    ProjectSaved {
        path: PathBuf,
        revision: u64,
    },
    Viewer(ViewerUpdate),
}

type SharedPrepared = Arc<Mutex<Option<Arc<PreparedDocument>>>>;

pub fn spawn_worker(
    rt: &tokio::runtime::Handle,
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<CommandEnvelope<TypesetCommand>>,
    update_tx: tokio::sync::mpsc::UnboundedSender<pj_runtime::UpdateEnvelope<TypesetUpdate>>,
    ctx: egui::Context,
) {
    let viewer_backend: SharedViewerBackend = Arc::new(Mutex::new(ViewerBackend::new()));
    let prepared_cache: SharedPrepared = Arc::new(Mutex::new(None));

    rt.spawn(async move {
        while let Some(envelope) = cmd_rx.recv().await {
            if !envelope.should_execute() {
                continue;
            }
            let sender = UpdateSender::for_job(&envelope, update_tx.clone());
            let vb = viewer_backend.clone();
            let cache = prepared_cache.clone();
            let repaint_ctx = ctx.clone();

            tokio::spawn(async move {
                dispatch(envelope.command, &vb, &cache, &sender).await;
                repaint_ctx.request_repaint();
            });
        }
    });
}

async fn dispatch(
    cmd: TypesetCommand,
    viewer_backend: &SharedViewerBackend,
    prepared_cache: &SharedPrepared,
    update_tx: &UpdateSender<TypesetUpdate>,
) {
    match cmd {
        TypesetCommand::AcquireImport { source, config, .. } => {
            let src_clone = source.clone();
            let cfg_clone = config.clone();
            let res = tokio::task::spawn_blocking(
                move || -> anyhow::Result<(ImportedSource, PreparedDocument)> {
                    let fetched = pj_import::fetch(&src_clone)?;
                    let capture = CapturingResolver::new(&fetched);
                    let prepared = prepare(
                        &TypesetInput {
                            text: fetched.payload.clone(),
                            format: fetched.kind,
                        },
                        &capture,
                        &ConversionOptions::from_config(&cfg_clone),
                    );
                    let raw_assets = Arc::new(capture.into_assets());
                    let report = fetched.asset_report();
                    let imported = ImportedSource {
                        source: src_clone,
                        payload: Arc::new(fetched.payload),
                        kind: fetched.kind,
                        raw_assets,
                        overrides: SectionOverrides::default(),
                        asset_report: Some(report),
                    };
                    Ok((imported, prepared))
                },
            )
            .await;

            match res {
                Ok(Ok((imported, prepared))) => {
                    let overrides = imported.overrides.clone();
                    let _ = update_tx.send_if_current(TypesetUpdate::ImportAcquired { imported });
                    let _ = update_tx.send_if_current(TypesetUpdate::Prepared {
                        outline: prepared.outline.clone(),
                        stats: prepared.stats,
                    });
                    let arc_prep = Arc::new(prepared);
                    *prepared_cache.lock().await = Some(arc_prep.clone());
                    compile_and_load_preview(
                        arc_prep,
                        overrides,
                        config,
                        ViewerInstallPolicy::ResetToStart,
                        viewer_backend,
                        update_tx,
                    )
                    .await;
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send_if_current(TypesetUpdate::Failed {
                        message: err.to_string(),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send_if_current(TypesetUpdate::Failed {
                        message: format!("Import task panicked: {err}"),
                    });
                }
            }
        }
        TypesetCommand::PrepareAndCompile {
            text,
            format,
            source_path,
            raw_assets,
            overrides,
            config,
            reset_scroll,
            ..
        } => {
            if text.trim().is_empty() {
                *prepared_cache.lock().await = None;
                return;
            }
            let cfg_for_prep = config.clone();
            let prep_res = tokio::task::spawn_blocking(move || {
                let conv = ConversionOptions::from_config(&cfg_for_prep);
                let input = TypesetInput { text, format };
                if let Some(assets) = raw_assets {
                    let map = MapResolver::new(assets.iter().cloned());
                    prepare(&input, &map, &conv)
                } else if let Some(path) = source_path {
                    let local = LocalDirResolver::for_source_file(&path);
                    prepare(&input, &local, &conv)
                } else {
                    prepare(&input, &NoAssets, &conv)
                }
            })
            .await;

            match prep_res {
                Ok(prepared) => {
                    let _ = update_tx.send_if_current(TypesetUpdate::Prepared {
                        outline: prepared.outline.clone(),
                        stats: prepared.stats,
                    });
                    let arc_prep = Arc::new(prepared);
                    *prepared_cache.lock().await = Some(arc_prep.clone());
                    let policy = if reset_scroll {
                        ViewerInstallPolicy::ResetToStart
                    } else {
                        ViewerInstallPolicy::PreserveLogicalLocation
                    };
                    compile_and_load_preview(
                        arc_prep,
                        overrides,
                        config,
                        policy,
                        viewer_backend,
                        update_tx,
                    )
                    .await;
                }
                Err(err) => {
                    let _ = update_tx.send_if_current(TypesetUpdate::Failed {
                        message: format!("Document preparation failed: {err}"),
                    });
                }
            }
        }
        TypesetCommand::RecompileCached {
            overrides, config, ..
        } => {
            let Some(arc_prep) = prepared_cache.lock().await.clone() else {
                return;
            };
            compile_and_load_preview(
                arc_prep,
                overrides,
                config,
                ViewerInstallPolicy::PreserveLogicalLocation,
                viewer_backend,
                update_tx,
            )
            .await;
        }
        TypesetCommand::ExportPdf {
            output_path,
            overrides,
            config,
            ..
        } => {
            let Some(arc_prep) = prepared_cache.lock().await.clone() else {
                let _ = update_tx.send(TypesetUpdate::Failed {
                    message: "No prepared document to export.".into(),
                });
                return;
            };
            let out_clone = output_path.clone();
            let res = tokio::task::spawn_blocking(move || -> anyhow::Result<usize> {
                let body = assemble_body(&arc_prep.body, &arc_prep.outline, &overrides);
                let out = compile_body_with_pages(&body, &arc_prep.assets, &config)?;
                pj_storage::write_atomic(&out_clone, &out.pdf_bytes)?;
                Ok(out.page_count)
            })
            .await;
            match res {
                Ok(Ok(page_count)) => {
                    let _ = update_tx.send(TypesetUpdate::ExportFinished {
                        path: output_path,
                        page_count,
                    });
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send(TypesetUpdate::Failed {
                        message: format!("Export failed: {err}"),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send(TypesetUpdate::Failed {
                        message: format!("Export task failed: {err}"),
                    });
                }
            }
        }
        TypesetCommand::OpenInImpose {
            staging_path,
            overrides,
            config,
            ..
        } => {
            let Some(arc_prep) = prepared_cache.lock().await.clone() else {
                let _ = update_tx.send(TypesetUpdate::Failed {
                    message: "No document ready to send to Impose.".into(),
                });
                return;
            };
            let target = staging_path.clone();
            let res = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let body = assemble_body(&arc_prep.body, &arc_prep.outline, &overrides);
                let out = compile_body_with_pages(&body, &arc_prep.assets, &config)?;
                pj_storage::write_atomic(&target, &out.pdf_bytes)?;
                open_in_impose(&target)?;
                Ok(())
            })
            .await;
            match res {
                Ok(Ok(())) => {
                    let _ = update_tx.send(TypesetUpdate::SentToImpose { path: staging_path });
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send(TypesetUpdate::Failed {
                        message: format!("Open in Impose failed: {err}"),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send(TypesetUpdate::Failed {
                        message: format!("Handoff task panicked: {err}"),
                    });
                }
            }
        }
        TypesetCommand::OpenProject { path } => {
            let p = path.clone();
            match tokio::task::spawn_blocking(move || pj_project::read_typeset_project(&p)).await {
                Ok(Ok(project)) => {
                    let _ = update_tx.send(TypesetUpdate::ProjectOpened {
                        path,
                        project: Box::new(project),
                    });
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send(TypesetUpdate::Failed {
                        message: format!("Failed to open project: {err}"),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send(TypesetUpdate::Failed {
                        message: format!("Project task panicked: {err}"),
                    });
                }
            }
        }
        TypesetCommand::SaveProject {
            path,
            project,
            revision,
        } => {
            let p = path.clone();
            match tokio::task::spawn_blocking(move || {
                pj_project::write_typeset_project(&p, &project)
            })
            .await
            {
                Ok(Ok(())) => {
                    let _ = update_tx.send(TypesetUpdate::ProjectSaved { path, revision });
                }
                Ok(Err(err)) => {
                    let _ = update_tx.send(TypesetUpdate::Failed {
                        message: format!("Failed to save project: {err}"),
                    });
                }
                Err(err) => {
                    let _ = update_tx.send(TypesetUpdate::Failed {
                        message: format!("Project save panicked: {err}"),
                    });
                }
            }
        }
        TypesetCommand::Viewer(vcmd) => {
            handle_viewer_command(vcmd, viewer_backend, update_tx, TypesetUpdate::Viewer).await;
        }
    }
}

async fn compile_and_load_preview(
    prepared: Arc<PreparedDocument>,
    overrides: SectionOverrides,
    config: TypesetConfig,
    policy: ViewerInstallPolicy,
    viewer_backend: &SharedViewerBackend,
    update_tx: &UpdateSender<TypesetUpdate>,
) {
    if !update_tx.should_execute() {
        return;
    }
    let compile_res = tokio::task::spawn_blocking(move || {
        let body = assemble_body(&prepared.body, &prepared.outline, &overrides);
        compile_body_with_pages(&body, &prepared.assets, &config)
    })
    .await;

    match compile_res {
        Ok(Ok(out)) => {
            if !update_tx.should_execute() {
                return;
            }
            let _ = update_tx.send_if_current(TypesetUpdate::Compiled {
                page_count: out.page_count,
            });
            handle_viewer_command(
                ViewerCommand::LoadBytes {
                    pdf_bytes: out.pdf_bytes,
                    install_policy: policy,
                },
                viewer_backend,
                update_tx,
                TypesetUpdate::Viewer,
            )
            .await;
        }
        Ok(Err(err)) => {
            let _ = update_tx.send_if_current(TypesetUpdate::Failed {
                message: err.to_string(),
            });
        }
        Err(err) => {
            let _ = update_tx.send_if_current(TypesetUpdate::Failed {
                message: format!("Typst compiler task failed: {err}"),
            });
        }
    }
}
