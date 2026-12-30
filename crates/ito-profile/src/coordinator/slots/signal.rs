//! The worker claims a capacity request before dropping its readers.
//! Cancellation races that claim under one lock, never across I/O.

use ito_domain::{ControlVersion, ExecutionId, Task};
use std::{
    sync::{Mutex, PoisonError},
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum YieldSlot {
    Held,
    Requested,
    Retiring,
}

pub(crate) struct Signal {
    yield_slot: Mutex<YieldSlot>,
    eligible: Mutex<Option<(ControlVersion, ExecutionId)>>,
    pub(crate) heartbeat: Mutex<Instant>,
}

impl Signal {
    pub(crate) fn publish(&self, task: &Task, idle: bool) {
        *self.eligible.lock().unwrap_or_else(PoisonError::into_inner) =
            idle.then_some((task.control_version(), task.execution().id));
    }

    #[cfg(test)]
    pub(super) fn publish_initial(&self, execution: ExecutionId) {
        *self.eligible.lock().expect("idle") = Some((ControlVersion::INITIAL, execution));
    }

    pub(super) fn clear(&self) {
        *self.eligible.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub(in crate::coordinator) fn eligible(&self) -> Option<ControlVersion> {
        self.eligible
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .map(|(intent, _)| intent)
    }

    pub(crate) fn current(&self, task: &Task) -> bool {
        *self.eligible.lock().unwrap_or_else(PoisonError::into_inner)
            == Some((task.control_version(), task.execution().id))
    }

    pub(crate) fn new() -> Self {
        Self {
            yield_slot: Mutex::new(YieldSlot::Held),
            eligible: Mutex::default(),
            heartbeat: Mutex::new(Instant::now()),
        }
    }

    pub(crate) fn requested(&self) -> bool {
        *self
            .yield_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            == YieldSlot::Requested
    }

    pub(crate) fn retiring(&self) -> bool {
        *self
            .yield_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            == YieldSlot::Retiring
    }

    fn change(&self, from: YieldSlot, to: YieldSlot) -> bool {
        let mut slot = self
            .yield_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *slot != from {
            return false;
        }
        *slot = to;
        true
    }

    pub(super) fn request(&self) -> bool {
        self.change(YieldSlot::Held, YieldSlot::Requested)
    }

    pub(super) fn withdraw(&self) {
        self.change(YieldSlot::Requested, YieldSlot::Held);
    }

    pub(crate) fn begin_yield(&self) -> bool {
        self.change(YieldSlot::Requested, YieldSlot::Retiring)
    }
}
