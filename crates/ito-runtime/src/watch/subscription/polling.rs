//! A missed wakeup only delays delivery by the bounded timeout. Never hold
//! a transaction or notification lock while waiting for client progress.

use std::time::Duration;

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
        self.poll_batch(scope, wait)?;
        self.queued()
    }

    /// Queue a new batch and report whether the scan advanced. This lets
    /// a host check [Self::visible_statuses] before borrowing the same batch
    /// with [Self::latest_batch]. An empty filtered batch still returns true.
    /// Retry a busy shared poll in place. On other errors resume at
    /// [Self::last_applied] with a new subscription.
    pub fn poll_batch(&mut self, scope: Scope, wait: Duration) -> Result<bool, ServiceError> {
        let next = self
            .poll(scope, wait)
            .map_err(|error| self.read_failure(error))?;
        let pending = self.open.as_mut().ok_or_else(closed)?;
        pending.delivered = next.is_some();
        if let Some(batch) = next {
            pending.batches.push_back(batch);
        }
        Ok(pending.delivered)
    }

    /// Recheck the grant and last acknowledged cursor before borrowing the
    /// most recent poll result. A timeout or acknowledgment of that batch
    /// leaves no result. A busy shared read can be repeated here. Other
    /// errors close the stream without advancing the cursor.
    pub fn latest_batch(&mut self, scope: Scope) -> Result<Option<&Batch>, ServiceError> {
        self.validate(scope)?;
        self.queued()
    }

    // Only the poll itself can deliver under the scan's authorization.
    // A later borrow must validate again, even for an empty filtered batch.
    fn queued(&mut self) -> Result<Option<&Batch>, ServiceError> {
        if self.is_cancelled() {
            self.close();
            return Err(closed());
        }
        let pending = self.open.as_ref().ok_or_else(closed)?;
        Ok(if pending.delivered {
            pending.batches.back()
        } else {
            None
        })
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
        if self.is_cancelled() {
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
