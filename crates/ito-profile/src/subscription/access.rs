//! The queue belongs either to the idle subscription or to a single
//! caller. Both acknowledgment and polling compete for that same queue.

use super::{Cursor, ProfileError, Stream, Subscription};
use crate::StoreFailure;
use std::sync::MutexGuard;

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

/// A call can already have queued a change or advanced its private cursor
/// when it unwinds. Cancel from the last published cursor in that case.
struct StreamCall<'a>(Option<&'a Subscription>);

impl Drop for StreamCall<'_> {
    fn drop(&mut self) {
        if let Some(stream) = self.0 {
            stream.cancel();
        }
    }
}

impl Subscription {
    // Check admission both before reporting Busy and before publishing a
    // result. If shutdown won, keep the cursor from before the call, even
    // when the runtime already applied the acknowledgment.
    fn admitted_access(&self) -> Result<MutexGuard<'_, Access>, ProfileError> {
        let mut access = self.access.lock().map_err(|_| ProfileError::Thread)?;
        if let Err(error) = self.shared.check_admission() {
            *access = Access::Cancelled(access.cursor());
            return Err(error);
        }
        Ok(access)
    }

    // Move the queue into the active call. No lock crosses a store access,
    // and cancellation can discard the result before it reaches the caller.
    pub(super) fn with_stream<T>(
        &self,
        call: impl FnOnce(&mut Stream) -> Result<T, ProfileError>,
    ) -> Result<T, ProfileError> {
        let mut stream = {
            let mut access = self.admitted_access()?;
            let cursor = access.cursor();
            match std::mem::replace(&mut *access, Access::Active(cursor)) {
                Access::Idle(stream) => stream,
                Access::Active(_) => return Err(StoreFailure::Busy.into()),
                cancelled @ Access::Cancelled(_) => {
                    *access = cancelled;
                    return Err(ProfileError::Cancelled);
                }
            }
        };
        let mut guard = StreamCall(Some(self));
        let result = call(&mut stream);
        let mut access = self.admitted_access()?;
        if matches!(*access, Access::Cancelled(_)) {
            return Err(ProfileError::Cancelled);
        }
        guard.0 = None;
        *access = Access::Idle(stream);
        result
    }
}
