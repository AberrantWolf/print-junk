//! Coordinator-owned identities. Mode settings never own session lifetime.
use crate::{DocumentId, PdfCommand, PdfUpdate};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionId(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RevisionId(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DestinationId {
    Viewer,
    Flashcards,
    Imposition,
    Typesetting,
    Project,
    ViewerDocument(DocumentId),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RequestLane {
    Import,
    Analysis,
    Preview,
    Export,
    Save,
    ViewerLoad,
    ViewerRender,
    Prefetch,
    Close,
}
impl RequestLane {
    pub fn replaceable(self) -> bool {
        !matches!(self, Self::Export | Self::Save | Self::Close)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JobContext {
    pub session: SessionId,
    pub request: RequestId,
    pub revision: RevisionId,
    pub destination: DestinationId,
    pub lane: RequestLane,
}

#[derive(Debug)]
struct Coordinator {
    session: SessionId,
    next_request: u64,
    latest: HashMap<(DestinationId, RequestLane), JobContext>,
}
impl Coordinator {
    fn accepts(&self, context: JobContext) -> bool {
        context.session == self.session
            && (!context.lane.replaceable()
                || self.latest.get(&(context.destination, context.lane)) == Some(&context))
    }
}

#[derive(Debug)]
pub struct CommandEnvelope {
    pub context: JobContext,
    pub command: PdfCommand,
    coordinator: Arc<Mutex<Coordinator>>,
}
impl CommandEnvelope {
    pub fn is_current(&self) -> bool {
        self.coordinator
            .lock()
            .expect("job coordinator poisoned")
            .accepts(self.context)
    }
    pub fn should_execute(&self) -> bool {
        !self.context.lane.replaceable() || self.is_current()
    }
}

#[derive(Debug, Clone)]
pub struct UpdateEnvelope {
    pub context: JobContext,
    pub update: PdfUpdate,
}

#[derive(Debug, Clone)]
pub struct CommandSender {
    sender: mpsc::UnboundedSender<CommandEnvelope>,
    coordinator: Arc<Mutex<Coordinator>>,
}

pub fn command_channel() -> (CommandSender, mpsc::UnboundedReceiver<CommandEnvelope>) {
    let (sender, receiver) = mpsc::unbounded_channel();
    (
        CommandSender {
            sender,
            coordinator: Arc::new(Mutex::new(Coordinator {
                session: SessionId(1),
                next_request: 0,
                latest: HashMap::new(),
            })),
        },
        receiver,
    )
}

impl CommandSender {
    pub fn new_session(&self) -> SessionId {
        let mut coordinator = self.coordinator.lock().expect("job coordinator poisoned");
        coordinator.session.0 = coordinator
            .session
            .0
            .checked_add(1)
            .expect("session ID exhausted");
        coordinator.latest.clear();
        coordinator.session
    }
    pub fn session(&self) -> SessionId {
        self.coordinator
            .lock()
            .expect("job coordinator poisoned")
            .session
    }
    pub fn accepts(&self, context: JobContext) -> bool {
        self.coordinator
            .lock()
            .expect("job coordinator poisoned")
            .accepts(context)
    }
    /// A late import/cache viewer load must not replace a more recent full
    /// preview in the same destination, even when they used separate lanes.
    pub fn accepts_viewer(&self, context: JobContext) -> bool {
        let coordinator = self.coordinator.lock().expect("job coordinator poisoned");
        coordinator.accepts(context)
            && !coordinator.latest.values().any(|latest| {
                latest.destination == context.destination
                    && matches!(
                        latest.lane,
                        RequestLane::Import | RequestLane::Preview | RequestLane::ViewerLoad
                    )
                    && latest.request.0 > context.request.0
            })
    }
    pub fn send(
        &self,
        command: PdfCommand,
    ) -> Result<(), Box<mpsc::error::SendError<CommandEnvelope>>> {
        self.send_to(command.job_lane().0, command)
    }
    pub fn send_to(
        &self,
        destination: DestinationId,
        command: PdfCommand,
    ) -> Result<(), Box<mpsc::error::SendError<CommandEnvelope>>> {
        let (_, lane, revision) = command.job_lane();
        let context = self.begin_job(destination, lane, revision);
        self.sender
            .send(CommandEnvelope {
                context,
                command,
                coordinator: self.coordinator.clone(),
            })
            .map_err(Box::new)
    }
    /// Register background work whose payload belongs to another native worker.
    /// It shares the same session, revision and lane ownership as PDF commands.
    pub fn begin_job(
        &self,
        destination: DestinationId,
        lane: RequestLane,
        revision: Option<u64>,
    ) -> JobContext {
        {
            let mut coordinator = self.coordinator.lock().expect("job coordinator poisoned");
            if lane == RequestLane::Import {
                coordinator
                    .latest
                    .retain(|(target, _), _| *target != destination);
            }
            coordinator.next_request = coordinator
                .next_request
                .checked_add(1)
                .expect("request ID exhausted");
            let context = JobContext {
                session: coordinator.session,
                request: RequestId(coordinator.next_request),
                revision: RevisionId(revision.unwrap_or(coordinator.next_request)),
                destination,
                lane,
            };
            if lane.replaceable() {
                coordinator.latest.insert((destination, lane), context);
            }
            context
        }
    }

    /// A viewer installation belongs to the original job, not the selected tab
    /// and not a newly allocated request that could outlive its source revision.
    pub fn followup(
        &self,
        context: JobContext,
        command: PdfCommand,
    ) -> Result<(), Box<mpsc::error::SendError<CommandEnvelope>>> {
        self.sender
            .send(CommandEnvelope {
                context,
                command,
                coordinator: self.coordinator.clone(),
            })
            .map_err(Box::new)
    }
}

#[derive(Debug, Clone)]
pub struct UpdateSender {
    context: JobContext,
    sender: mpsc::UnboundedSender<UpdateEnvelope>,
    coordinator: Option<Arc<Mutex<Coordinator>>>,
}
impl UpdateSender {
    pub fn should_execute(&self) -> bool {
        !self.context.lane.replaceable() || self.is_current()
    }
    pub fn new(context: JobContext, sender: mpsc::UnboundedSender<UpdateEnvelope>) -> Self {
        Self {
            context,
            sender,
            coordinator: None,
        }
    }
    pub fn for_job(job: &CommandEnvelope, sender: mpsc::UnboundedSender<UpdateEnvelope>) -> Self {
        Self {
            context: job.context,
            sender,
            coordinator: Some(job.coordinator.clone()),
        }
    }
    pub fn is_current(&self) -> bool {
        self.coordinator.as_ref().is_none_or(|coordinator| {
            coordinator
                .lock()
                .expect("job coordinator poisoned")
                .accepts(self.context)
        })
    }
    pub fn send(
        &self,
        update: PdfUpdate,
    ) -> Result<(), Box<mpsc::error::SendError<UpdateEnvelope>>> {
        self.sender
            .send(UpdateEnvelope {
                context: self.context,
                update,
            })
            .map_err(Box::new)
    }

    /// Send only when this replaceable request still owns its lane. Handlers use
    /// this immediately after expensive work so obsolete previews never copy
    /// large payloads into the UI channel.
    pub fn send_if_current(
        &self,
        update: PdfUpdate,
    ) -> Result<(), Box<mpsc::error::SendError<UpdateEnvelope>>> {
        if self.should_execute() {
            self.send(update)
        } else {
            Ok(())
        }
    }
}

impl PdfCommand {
    fn job_lane(&self) -> (DestinationId, RequestLane, Option<u64>) {
        use DestinationId as D;
        use RequestLane as L;
        match self {
            Self::FlashcardsLoadCsv { .. }
            | Self::FlashcardsLoadConfig { .. }
            | Self::FlashcardsLoadText { .. } => (D::Flashcards, L::Import, None),
            Self::FlashcardsGenerate { .. } => (D::Flashcards, L::Export, None),
            Self::ImposeLoad { .. } | Self::ImposeLoadConfig { .. } => {
                (D::Imposition, L::Import, None)
            }
            Self::ImposeGeneratePreview { revision, .. } => {
                (D::Imposition, L::Preview, Some(*revision))
            }
            Self::ImposeGenerate { .. } => (D::Imposition, L::Export, None),
            Self::ImposeCalculateStats { revision, .. } => {
                (D::Imposition, L::Analysis, Some(*revision))
            }
            Self::CalibrationGenerate { .. } => (D::Project, L::Export, None),
            Self::ViewerLoad { .. } | Self::ViewerLoadBytes { .. } => {
                (D::Viewer, L::ViewerLoad, None)
            }
            Self::ViewerRenderPage { doc_id, .. } => {
                (D::ViewerDocument(*doc_id), L::ViewerRender, None)
            }
            Self::ViewerPrefetchPages { doc_id, .. } => {
                (D::ViewerDocument(*doc_id), L::Prefetch, None)
            }
            Self::ViewerClose { doc_id } => (D::ViewerDocument(*doc_id), L::Close, None),
            #[cfg(not(target_arch = "wasm32"))]
            Self::TypesetGeneratePreview { .. } | Self::TypesetCompileImported { .. } => {
                (D::Typesetting, L::Preview, None)
            }
            #[cfg(not(target_arch = "wasm32"))]
            Self::TypesetImport { .. }
            | Self::TypesetReconvert { .. }
            | Self::TypesetLoadEditable { .. }
            | Self::TypesetUsePdfForImpose { .. } => (D::Typesetting, L::Import, None),
            #[cfg(not(target_arch = "wasm32"))]
            Self::TypesetGenerate { .. }
            | Self::TypesetSendToImpose { .. }
            | Self::TypesetGenerateImported { .. }
            | Self::TypesetSendImportedToImpose { .. } => (D::Typesetting, L::Export, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_import_viewer_cannot_replace_a_newer_preview() {
        let (sender, _) = command_channel();
        let imported = sender.begin_job(DestinationId::Typesetting, RequestLane::Import, Some(1));
        let preview = sender.begin_job(DestinationId::Typesetting, RequestLane::Preview, Some(2));
        assert!(sender.accepts(imported));
        assert!(!sender.accepts_viewer(imported));
        assert!(sender.accepts_viewer(preview));
        sender.begin_job(DestinationId::Typesetting, RequestLane::Export, Some(2));
        assert!(sender.accepts_viewer(preview));
    }
    fn preview(revision: u64) -> PdfCommand {
        PdfCommand::ImposeGeneratePreview {
            revision,
            options: crate::ImpositionJobOptions::default(),
        }
    }
    #[test]
    fn old_project_completions_cannot_enter_new_project() {
        let (tx, mut rx) = command_channel();
        tx.send(preview(99)).unwrap();
        let old = rx.try_recv().unwrap();
        tx.new_session();
        tx.send(preview(1)).unwrap();
        let new = rx.try_recv().unwrap();
        assert!(!tx.accepts(old.context));
        assert!(tx.accepts(new.context));
        tx.followup(
            old.context,
            PdfCommand::ViewerLoadBytes {
                pdf_bytes: vec![],
                install_policy: crate::ViewerInstallPolicy::PreserveLogicalLocation,
            },
        )
        .unwrap();
        assert!(!rx.try_recv().unwrap().is_current());
    }
    #[test]
    fn export_does_not_invalidate_preview_or_other_exports() {
        let (tx, mut rx) = command_channel();
        tx.send(preview(1)).unwrap();
        let preview = rx.try_recv().unwrap();
        for _ in 0..2 {
            tx.send(PdfCommand::ImposeGenerate {
                options: crate::ImpositionJobOptions::default(),
                output_path: "output.pdf".into(),
                preview_sources: vec![],
            })
            .unwrap();
        }
        let first = rx.try_recv().unwrap();
        let second = rx.try_recv().unwrap();
        assert!(preview.is_current() && first.is_current() && second.is_current());
    }
    #[test]
    fn coalescing_is_local_to_a_lane_and_viewer_document() {
        let (tx, mut rx) = command_channel();
        tx.send(preview(1)).unwrap();
        let old = rx.try_recv().unwrap();
        tx.send(preview(2)).unwrap();
        let latest = rx.try_recv().unwrap();
        tx.send(PdfCommand::ViewerRenderPage {
            doc_id: DocumentId(1),
            page_index: 0,
            render_scale: 1.0,
        })
        .unwrap();
        let viewer = rx.try_recv().unwrap();
        tx.send(PdfCommand::ViewerRenderPage {
            doc_id: DocumentId(2),
            page_index: 0,
            render_scale: 1.0,
        })
        .unwrap();
        assert!(!old.is_current());
        assert!(latest.is_current() && viewer.is_current());
    }

    #[test]
    fn send_if_current_drops_superseded_replaceable_updates_only() {
        let (cmd_tx, mut cmd_rx) = command_channel();
        let (upd_tx, mut upd_rx) = mpsc::unbounded_channel();

        cmd_tx.send(preview(1)).unwrap();
        let stale_preview = cmd_rx.try_recv().unwrap();
        cmd_tx.send(preview(2)).unwrap();
        let live_preview = cmd_rx.try_recv().unwrap();

        cmd_tx
            .send(PdfCommand::ImposeGenerate {
                options: crate::ImpositionJobOptions::default(),
                output_path: "out.pdf".into(),
                preview_sources: vec![],
            })
            .unwrap();
        let export_job = cmd_rx.try_recv().unwrap();

        let stale_sender = UpdateSender::for_job(&stale_preview, upd_tx.clone());
        let live_sender = UpdateSender::for_job(&live_preview, upd_tx.clone());
        let export_sender = UpdateSender::for_job(&export_job, upd_tx);

        stale_sender
            .send_if_current(PdfUpdate::Error {
                message: "stale".into(),
            })
            .unwrap();
        live_sender
            .send_if_current(PdfUpdate::Error {
                message: "live".into(),
            })
            .unwrap();
        export_sender
            .send_if_current(PdfUpdate::Error {
                message: "export".into(),
            })
            .unwrap();

        let first = upd_rx.try_recv().unwrap();
        let second = upd_rx.try_recv().unwrap();
        assert!(upd_rx.try_recv().is_err());
        assert!(matches!(first.update, PdfUpdate::Error { message } if message == "live"));
        assert!(matches!(second.update, PdfUpdate::Error { message } if message == "export"));
    }
}
