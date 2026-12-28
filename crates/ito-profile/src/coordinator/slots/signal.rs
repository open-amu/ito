//! The worker claims a capacity request before dropping its readers.
//! Cancellation races that claim under one lock, never across I/O.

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
    pub(crate) heartbeat: Mutex<Instant>,
}

impl Signal {
    pub(super) fn new() -> Self {
        Self {
            yield_slot: Mutex::new(YieldSlot::Held),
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

    pub(super) fn retiring(&self) -> bool {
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
