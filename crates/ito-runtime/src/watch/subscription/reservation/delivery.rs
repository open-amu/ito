//! Snapshot credits also cover the wait for visibility checks. Only the
//! original stream can finish this handoff at the same cursor.

use super::{
    Arc, AtomicBool, Cursor, Scope, ServiceError, Slot, StoreFailure, Subscription, WatchStore,
    closed,
};
use crate::watch::snapshot::check_age;

/// Temporary storage of one complete list. Keep its one to four credits
/// while joining observations. Finish within 30 seconds to return the
/// rows to the caller. Dropping it releases credits without delivery.
///
/// ```
/// use ito_runtime::watch::ListRows;
/// fn discard<T>(rows: ListRows<T>) { drop(rows); }
/// ```
/// ```compile_fail
/// use ito_runtime::watch::ListRows;
/// fn reuse<T>(rows: ListRows<T>) { drop(rows); drop(rows); }
/// ```
pub struct ListRows<T> {
    pub(super) rows: Vec<T>,
    pub(super) issued_at: u64,
    pub(super) cursor: Cursor,
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) _credits: Vec<Slot>,
}

impl<T> ListRows<T> {
    /// Join transient observations before delivery. A status has no
    /// authority to add rows or advance the paired replay position.
    pub fn rows_mut(&mut self) -> &mut [T] {
        &mut self.rows
    }

    /// Recheck the grant, position, age and cancellation after joining
    /// observations. On a busy or expired final check rebuild the list.
    pub fn finish<S: WatchStore>(
        self,
        scope: Scope,
        stream: &mut Subscription<'_, S>,
    ) -> Result<Vec<T>, ServiceError> {
        if !Arc::ptr_eq(&self.cancelled, &stream.cancelled) || self.cursor != stream.last_applied()
        {
            return Err(StoreFailure::StalePlan.into());
        }
        stream.check_scope(scope)?;
        let now = stream
            .store
            .validate_cursor(scope, self.cursor.scanned())
            .map_err(|error| stream.read_failure(error.into()))?;
        if stream.is_cancelled() {
            stream.close();
            return Err(closed());
        }
        check_age(self.issued_at, now)?;
        Ok(self.rows)
    }
}
