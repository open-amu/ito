//! A pressure request refers to one published offer. A new reader, progress
//! or changed intent can withdraw it under the same lock as the final claim.

use super::super::SlotPressure;
use ito_domain::{ControlVersion, ExecutionId, Task};
use ito_engine::drive::queue::YieldOrder;
use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    time::Instant,
};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Offer {
    pub(super) intent: ControlVersion,
    execution: ExecutionId,
    pub(super) order: YieldOrder,
}

#[derive(Clone, Copy)]
enum YieldSlot {
    Held(Option<Offer>),
    Requested(Offer, SlotPressure),
    Retiring(Offer, SlotPressure, bool),
}

impl YieldSlot {
    fn offer(self) -> Option<Offer> {
        match self {
            Self::Held(offer) => offer,
            Self::Requested(offer, _) => Some(offer),
            Self::Retiring(..) => None,
        }
    }
}

/// One request per worker. The coordinator can withdraw it before a
/// retirement claim. After a claim the registration counts until join.
pub(crate) struct Signal {
    yield_slot: Mutex<YieldSlot>,
    pub(crate) heartbeat: Mutex<Instant>,
}

impl Signal {
    pub(crate) fn new() -> Self {
        Self {
            yield_slot: Mutex::new(YieldSlot::Held(None)),
            heartbeat: Mutex::new(Instant::now()),
        }
    }

    fn slot(&self) -> MutexGuard<'_, YieldSlot> {
        self.yield_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn replace(&self, offer: Option<Offer>) {
        let mut slot = self.slot();
        // Changed cost alone must not starve playback on a fast writer.
        // Never carry an ordinary request from a stall into a download.
        *slot = match (*slot, offer) {
            (YieldSlot::Requested(old, waiter), Some(new))
                if old.execution == new.execution
                    && old.intent == new.intent
                    && waiter.allows(new.order) =>
            {
                YieldSlot::Requested(new, waiter)
            }
            (current @ YieldSlot::Retiring(..), _) => current,
            (YieldSlot::Held(_) | YieldSlot::Requested(..), _) => YieldSlot::Held(offer),
        };
    }

    pub(crate) fn publish(&self, task: &Task, order: Option<YieldOrder>) {
        self.replace(order.map(|order| Offer {
            intent: task.control_version(),
            execution: task.execution().id,
            order,
        }));
    }

    #[cfg(test)]
    pub(super) fn publish_initial(&self, execution: ExecutionId) {
        self.replace(Some(Offer {
            intent: ControlVersion::INITIAL,
            execution,
            order: YieldOrder::Idle,
        }));
    }

    pub(super) fn clear(&self) {
        self.replace(None);
    }

    pub(super) fn offer(&self) -> Option<Offer> {
        self.slot().offer()
    }

    #[cfg(test)]
    pub(in crate::coordinator) fn eligible(&self) -> Option<ControlVersion> {
        self.offer().map(|offer| offer.intent)
    }

    #[cfg(test)]
    pub(crate) fn current(&self, task: &Task) -> bool {
        self.offer().is_some_and(|offer| {
            (offer.intent, offer.execution) == (task.control_version(), task.execution().id)
        })
    }

    #[cfg(test)]
    pub(crate) fn requested(&self) -> bool {
        matches!(*self.slot(), YieldSlot::Requested(..))
    }

    pub(crate) fn retiring(&self) -> bool {
        matches!(*self.slot(), YieldSlot::Retiring(..))
    }

    pub(super) fn reserved(&self) -> Option<SlotPressure> {
        match *self.slot() {
            YieldSlot::Retiring(_, waiter, _) => Some(waiter),
            YieldSlot::Held(_) | YieldSlot::Requested(..) => None,
        }
    }

    pub(super) fn claimed(&self) -> Option<(ControlVersion, YieldOrder, bool)> {
        match *self.slot() {
            YieldSlot::Retiring(offer, _, advanced) => Some((offer.intent, offer.order, advanced)),
            YieldSlot::Held(_) | YieldSlot::Requested(..) => None,
        }
    }

    pub(super) fn request(&self, offer: Offer, waiting: SlotPressure) -> bool {
        let mut slot = self.slot();
        if matches!(*slot, YieldSlot::Held(Some(current)) if current == offer)
            && waiting.allows(offer.order)
        {
            *slot = YieldSlot::Requested(offer, waiting);
            return true;
        }
        false
    }

    pub(super) fn withdraw(&self) {
        let mut slot = self.slot();
        if let YieldSlot::Requested(offer, _) = *slot {
            *slot = YieldSlot::Held(Some(offer));
        }
    }

    pub(crate) fn waiting(&self) -> Option<SlotPressure> {
        match *self.slot() {
            YieldSlot::Requested(_, waiter) => Some(waiter),
            YieldSlot::Held(_) | YieldSlot::Retiring(..) => None,
        }
    }

    pub(crate) fn begin_yield(&self, waiter: SlotPressure, advanced: bool) -> bool {
        let mut slot = self.slot();
        if let YieldSlot::Requested(offer, current) = *slot
            && current == waiter
        {
            *slot = YieldSlot::Retiring(offer, waiter, advanced);
            return true;
        }
        false
    }
}
