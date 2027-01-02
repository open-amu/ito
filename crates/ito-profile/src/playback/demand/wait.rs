//! A fresh open keeps a bounded opportunity after recheck. An idle
//! reader seeking a new lease only needs protection while its call lives.

use ito_domain::ControlVersion;
use std::{
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub(super) enum Stage {
    Queued(Instant),
    Checking,
    Ready(Instant),
}

impl Stage {
    pub(super) fn pending(self, now: Instant) -> bool {
        match self {
            Self::Checking => true,
            Self::Queued(start) | Self::Ready(start) => {
                now.saturating_duration_since(start) < Duration::from_secs(30)
            }
        }
    }
}

// Reacquisition lasts only for the reads that requested it. A single
// weak token represents all those calls, without a list of waiters.
// An explicit open instead retains the normal opportunity after recheck.
pub(super) struct ReaderWait {
    pub(super) intent: ControlVersion,
    pub(super) priority: Option<ito_domain::FileId>,
    pub(super) stage: Stage,
    pub(super) renewal: Option<Weak<()>>,
}

impl ReaderWait {
    pub(super) fn pending(&self, intent: ControlVersion, now: Instant) -> bool {
        self.intent == intent
            && self.stage.pending(now)
            && self
                .renewal
                .as_ref()
                .is_none_or(|calls| calls.strong_count() != 0)
    }

    pub(super) fn join(&mut self, hold: Option<&mut Arc<()>>) -> bool {
        if let Some(calls) = &self.renewal {
            let Some(active) = calls.upgrade() else {
                return false;
            };
            if let Some(hold) = hold {
                *hold = active;
            } else {
                self.renewal = None;
            }
        }
        true
    }
}
