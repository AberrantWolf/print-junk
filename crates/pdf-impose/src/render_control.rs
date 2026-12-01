use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use crate::{ImposeError, Result};

/// Runtime-neutral cooperative cancellation for CPU-heavy imposition renders.
/// GUI coordinators may cancel obsolete previews; CLI and final exports pass a
/// never-cancelled control.
#[derive(Debug, Clone, Default)]
pub struct RenderControl {
    cancelled: Arc<AtomicBool>,
}

impl RenderControl {
    pub fn never_cancelled() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(ImposeError::Cancelled)
        } else {
            Ok(())
        }
    }
}
