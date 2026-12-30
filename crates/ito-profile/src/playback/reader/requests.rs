//! The next admitted range replaces a timed-out request still in the slot.
//! A worker that already took the old request owns only its private reply.

use super::{PlaybackWake, ProfileError, ReadReply, StoreFailure};
use std::{
    sync::{Arc, Mutex, PoisonError, atomic::AtomicBool},
    time::Instant,
};

pub(in crate::playback) struct ReadRequest {
    pub(in crate::playback) offset: i64,
    pub(in crate::playback) length: i64,
    pub(in crate::playback) deadline: Instant,
    pub(in crate::playback) reply: Arc<ReadReply>,
    pub(in crate::playback) cancelled: Arc<AtomicBool>,
}

enum ReadSlot {
    Active(Option<ReadRequest>),
    Expired,
    Closed,
}

/// One slot per physical lease. Only the caller keeps a strong reference
/// between turns. Dropping it wakes the worker to release its guard.
pub(in crate::playback) struct Requests {
    pub(in crate::playback) wake: Arc<PlaybackWake>,
    slot: Mutex<ReadSlot>,
}

impl Requests {
    pub(in crate::playback) fn new(wake: &Arc<PlaybackWake>) -> Arc<Self> {
        Arc::new(Self {
            wake: Arc::clone(wake),
            slot: Mutex::new(ReadSlot::Active(None)),
        })
    }

    pub(super) fn expired(&self) -> Result<bool, ProfileError> {
        // An expiry already published by this worker survives ordinary
        // group closure. For every other slot consult the final reason
        // after observing that slot, including during submit.
        let slot = self.slot.lock().map_err(|_| ProfileError::Thread)?;
        match (self.wake.termination(), &*slot) {
            (Some(ProfileError::Storage(StoreFailure::Busy)), _) | (_, ReadSlot::Expired) => {
                Ok(true)
            }
            (Some(error), _) => Err(error),
            (None, ReadSlot::Active(_)) => Ok(false),
            (None, ReadSlot::Closed) => Err(ProfileError::ReaderClosed),
        }
    }

    pub(super) fn submit(&self, request: ReadRequest) -> Result<(), ProfileError> {
        let mut slot = self.slot.lock().map_err(|_| ProfileError::Thread)?;
        match &mut *slot {
            ReadSlot::Active(queued) => {
                *queued = Some(request);
                Ok(())
            }
            ReadSlot::Expired => Err(StoreFailure::Busy.into()),
            ReadSlot::Closed => Err(self
                .wake
                .termination()
                .unwrap_or(ProfileError::ReaderClosed)),
        }
    }

    pub(in crate::playback) fn take(&self) -> Option<ReadRequest> {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        match &mut *slot {
            ReadSlot::Active(queued) => queued.take(),
            ReadSlot::Expired | ReadSlot::Closed => None,
        }
    }

    pub(in crate::playback) fn expire(&self) {
        *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = ReadSlot::Expired;
    }

    pub(in crate::playback) fn close(&self) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*slot, ReadSlot::Active(_)) {
            *slot = ReadSlot::Closed;
        }
    }
}

impl Drop for Requests {
    fn drop(&mut self) {
        self.wake.notify();
    }
}

#[cfg(test)]
mod tests;
