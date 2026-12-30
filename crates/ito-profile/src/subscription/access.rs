//! The queue belongs either to the idle subscription or to a single
//! caller. Both acknowledgment and polling compete for that same queue.

use super::{Cursor, ProfileError, Stream, Subscription};
use crate::StoreFailure;
use std::sync::atomic::Ordering;

pub(super) enum Access {
    Idle(Stream),
    Active(Cursor),
    Cancelled(Cursor),
}

impl Access {
    pub(super) fn cursor(&self) -> Cursor {
        match self {
            Self::Idle(stream) => stream.runtime.last_applied(),
            Self::Active(cursor) | Self::Cancelled(cursor) => *cursor,
        }
    }
}

impl Subscription {
    fn interruption(&self) -> ProfileError {
        if self.shared.closing.load(Ordering::Acquire) {
            ProfileError::Closed
        } else {
            ProfileError::Cancelled
        }
    }

    // Move the queue into the active call. No lock crosses a store access,
    // and cancellation can discard the result before it reaches the caller.
    pub(super) fn with_stream<T>(
        &self,
        call: impl FnOnce(&mut Stream) -> Result<T, ProfileError>,
    ) -> Result<T, ProfileError> {
        let mut stream = {
            let mut access = self.access.lock().map_err(|_| ProfileError::Thread)?;
            let cursor = access.cursor();
            match std::mem::replace(&mut *access, Access::Active(cursor)) {
                Access::Idle(stream) => stream,
                Access::Active(_) => return Err(StoreFailure::Busy.into()),
                cancelled @ Access::Cancelled(_) => {
                    *access = cancelled;
                    return Err(self.interruption());
                }
            }
        };
        let result = match self.shared.ensure_open() {
            Ok(()) => call(&mut stream),
            Err(error) => {
                stream.runtime.close();
                Err(error)
            }
        };
        let mut access = self.access.lock().map_err(|_| ProfileError::Thread)?;
        if matches!(*access, Access::Cancelled(_)) {
            return Err(self.interruption());
        }
        *access = Access::Idle(stream);
        result
    }
}
