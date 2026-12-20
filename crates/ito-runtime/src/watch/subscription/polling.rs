//! A missed wakeup only delays delivery by the bounded timeout. Never hold
//! a transaction or notification lock while waiting for client progress.

use std::{sync::atomic::Ordering, time::Duration};

use ito_ports::{
    acceptance::Scope,
    store::StoreFailure,
    watch::{Scan, WatchStore},
};

use super::{Batch, Cursor, MAX_BATCHES, Subscription, closed};
use crate::ServiceError;

impl<S: WatchStore> Subscription<'_, S> {
    /// Poll for changes, optionally waiting up to one second. Repeat after
    /// an empty poll. A batch can advance the cursor even when empty. On
    /// backlog exhaustion the stream closes and reports quota exhaustion.
    pub fn next_batch(
        &mut self,
        scope: Scope,
        wait: Duration,
    ) -> Result<Option<&Batch>, ServiceError> {
        let next = match self.poll(scope, wait) {
            Ok(next) => next,
            Err(error) => {
                self.close();
                return Err(error);
            }
        };
        let Some(batch) = next else {
            return Ok(None);
        };
        let pending = self.open.as_mut().ok_or_else(closed)?;
        pending.batches.push_back(batch);
        Ok(pending.batches.back())
    }

    fn poll(&self, scope: Scope, wait: Duration) -> Result<Option<Batch>, ServiceError> {
        let pending = self.open.as_ref().ok_or_else(closed)?;
        let after = pending.batches.back().map_or(self.applied, Batch::cursor);
        let registered = self.store.register()?;
        let mut scan = self.scan(scope, after)?;
        if scan.scanned == after.scanned() && !wait.is_zero() {
            self.store
                .wait(registered, wait.min(Duration::from_secs(1)))?;
            scan = self.scan(scope, after)?;
        }
        if self.cancelled.load(Ordering::Acquire) {
            return Err(closed());
        }
        if scan.scanned == after.scanned() {
            return Ok(None);
        }
        if pending.batches.len() == MAX_BATCHES {
            return Err(StoreFailure::QuotaExceeded.into());
        }
        Ok(Some(Batch::new(after, scan)))
    }

    fn scan(&self, scope: Scope, after: Cursor) -> Result<Scan, ServiceError> {
        // The last acknowledged position may have expired while a later
        // batch is still queued. Do not extend a broken chain.
        self.authorize(scope)?;
        Ok(self
            .store
            .scan(scope, after.filter(), after.scanned(), self.limit)?)
    }
}
