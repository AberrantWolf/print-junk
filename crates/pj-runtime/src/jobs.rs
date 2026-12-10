//! Coordinator-owned identities. Tool settings never own session lifetime.

use crate::DocumentId;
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
    Primary,
    Viewer,
    Project,
    Calibration,
    Flashcards,
    Imposition,
    Typesetting,
    Slot(u16),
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

/// Routing contract implemented by each studio app's command enum.
pub trait RoutedCommand {
    fn job_lane(&self) -> (DestinationId, RequestLane, Option<u64>);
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
pub struct CommandEnvelope<C> {
    pub context: JobContext,
    pub command: C,
    coordinator: Arc<Mutex<Coordinator>>,
}

impl<C> CommandEnvelope<C> {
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
pub struct UpdateEnvelope<U> {
    pub context: JobContext,
    pub update: U,
}

#[derive(Debug)]
pub struct CommandSender<C> {
    sender: mpsc::UnboundedSender<CommandEnvelope<C>>,
    coordinator: Arc<Mutex<Coordinator>>,
}

impl<C> Clone for CommandSender<C> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            coordinator: self.coordinator.clone(),
        }
    }
}

pub fn command_channel<C>() -> (
    CommandSender<C>,
    mpsc::UnboundedReceiver<CommandEnvelope<C>>,
) {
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

impl<C> CommandSender<C> {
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

    /// Register background work whose payload belongs to another native worker.
    pub fn begin_job(
        &self,
        destination: DestinationId,
        lane: RequestLane,
        revision: Option<u64>,
    ) -> JobContext {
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

    /// A viewer installation belongs to the original job, not a newly allocated
    /// request that could outlive its source revision.
    pub fn followup(
        &self,
        context: JobContext,
        command: C,
    ) -> Result<(), Box<mpsc::error::SendError<CommandEnvelope<C>>>> {
        self.sender
            .send(CommandEnvelope {
                context,
                command,
                coordinator: self.coordinator.clone(),
            })
            .map_err(Box::new)
    }
}

impl<C: RoutedCommand> CommandSender<C> {
    pub fn send(&self, command: C) -> Result<(), Box<mpsc::error::SendError<CommandEnvelope<C>>>> {
        self.send_to(command.job_lane().0, command)
    }

    pub fn send_to(
        &self,
        destination: DestinationId,
        command: C,
    ) -> Result<(), Box<mpsc::error::SendError<CommandEnvelope<C>>>> {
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
}

#[derive(Debug)]
pub struct UpdateSender<U> {
    context: JobContext,
    sender: mpsc::UnboundedSender<UpdateEnvelope<U>>,
    coordinator: Option<Arc<Mutex<Coordinator>>>,
}

impl<U> Clone for UpdateSender<U> {
    fn clone(&self) -> Self {
        Self {
            context: self.context,
            sender: self.sender.clone(),
            coordinator: self.coordinator.clone(),
        }
    }
}

impl<U> UpdateSender<U> {
    pub fn should_execute(&self) -> bool {
        !self.context.lane.replaceable() || self.is_current()
    }

    pub fn new(context: JobContext, sender: mpsc::UnboundedSender<UpdateEnvelope<U>>) -> Self {
        Self {
            context,
            sender,
            coordinator: None,
        }
    }

    pub fn for_job<C>(
        job: &CommandEnvelope<C>,
        sender: mpsc::UnboundedSender<UpdateEnvelope<U>>,
    ) -> Self {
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

    pub fn send(&self, update: U) -> Result<(), Box<mpsc::error::SendError<UpdateEnvelope<U>>>> {
        self.sender
            .send(UpdateEnvelope {
                context: self.context,
                update,
            })
            .map_err(Box::new)
    }

    pub fn send_if_current(
        &self,
        update: U,
    ) -> Result<(), Box<mpsc::error::SendError<UpdateEnvelope<U>>>> {
        if self.should_execute() {
            self.send(update)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    enum TestCmd {
        Preview(u64),
        Export,
        ViewerRender(DocumentId),
        ViewerLoad,
    }

    impl RoutedCommand for TestCmd {
        fn job_lane(&self) -> (DestinationId, RequestLane, Option<u64>) {
            match self {
                Self::Preview(rev) => (DestinationId::Primary, RequestLane::Preview, Some(*rev)),
                Self::Export => (DestinationId::Primary, RequestLane::Export, None),
                Self::ViewerRender(id) => (
                    DestinationId::ViewerDocument(*id),
                    RequestLane::ViewerRender,
                    None,
                ),
                Self::ViewerLoad => (DestinationId::Viewer, RequestLane::ViewerLoad, None),
            }
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct TestUpdate(&'static str);

    #[test]
    fn late_import_viewer_cannot_replace_a_newer_preview() {
        let (sender, _) = command_channel::<TestCmd>();
        let imported = sender.begin_job(DestinationId::Primary, RequestLane::Import, Some(1));
        let preview = sender.begin_job(DestinationId::Primary, RequestLane::Preview, Some(2));
        assert!(sender.accepts(imported));
        assert!(!sender.accepts_viewer(imported));
        assert!(sender.accepts_viewer(preview));
        sender.begin_job(DestinationId::Primary, RequestLane::Export, Some(2));
        assert!(sender.accepts_viewer(preview));
    }

    #[test]
    fn old_project_completions_cannot_enter_new_project() {
        let (tx, mut rx) = command_channel();
        tx.send(TestCmd::Preview(99)).unwrap();
        let old = rx.try_recv().unwrap();
        tx.new_session();
        tx.send(TestCmd::Preview(1)).unwrap();
        let new = rx.try_recv().unwrap();
        assert!(!tx.accepts(old.context));
        assert!(tx.accepts(new.context));
        tx.followup(old.context, TestCmd::ViewerLoad).unwrap();
        assert!(!rx.try_recv().unwrap().is_current());
    }

    #[test]
    fn export_does_not_invalidate_preview_or_other_exports() {
        let (tx, mut rx) = command_channel();
        tx.send(TestCmd::Preview(1)).unwrap();
        let preview = rx.try_recv().unwrap();
        for _ in 0..2 {
            tx.send(TestCmd::Export).unwrap();
        }
        let first = rx.try_recv().unwrap();
        let second = rx.try_recv().unwrap();
        assert!(preview.is_current() && first.is_current() && second.is_current());
    }

    #[test]
    fn coalescing_is_local_to_a_lane_and_viewer_document() {
        let (tx, mut rx) = command_channel();
        tx.send(TestCmd::Preview(1)).unwrap();
        let old = rx.try_recv().unwrap();
        tx.send(TestCmd::Preview(2)).unwrap();
        let latest = rx.try_recv().unwrap();
        tx.send(TestCmd::ViewerRender(DocumentId(1))).unwrap();
        let viewer = rx.try_recv().unwrap();
        tx.send(TestCmd::ViewerRender(DocumentId(2))).unwrap();
        assert!(!old.is_current());
        assert!(latest.is_current() && viewer.is_current());
    }

    #[test]
    fn send_if_current_drops_superseded_replaceable_updates_only() {
        let (cmd_tx, mut cmd_rx) = command_channel();
        let (upd_tx, mut upd_rx) = mpsc::unbounded_channel();

        cmd_tx.send(TestCmd::Preview(1)).unwrap();
        let stale_preview = cmd_rx.try_recv().unwrap();
        cmd_tx.send(TestCmd::Preview(2)).unwrap();
        let live_preview = cmd_rx.try_recv().unwrap();
        cmd_tx.send(TestCmd::Export).unwrap();
        let export_job = cmd_rx.try_recv().unwrap();

        let stale_sender = UpdateSender::for_job(&stale_preview, upd_tx.clone());
        let live_sender = UpdateSender::for_job(&live_preview, upd_tx.clone());
        let export_sender = UpdateSender::for_job(&export_job, upd_tx);

        stale_sender.send_if_current(TestUpdate("stale")).unwrap();
        live_sender.send_if_current(TestUpdate("live")).unwrap();
        export_sender.send_if_current(TestUpdate("export")).unwrap();

        let first = upd_rx.try_recv().unwrap();
        let second = upd_rx.try_recv().unwrap();
        assert!(upd_rx.try_recv().is_err());
        assert_eq!(first.update, TestUpdate("live"));
        assert_eq!(second.update, TestUpdate("export"));
    }
}
