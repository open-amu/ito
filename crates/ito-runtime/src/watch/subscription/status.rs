//! Fresh status reads share the subscription's grant and filter. They
//! cannot acknowledge a queued change or extend an expired replay chain.

use super::{Subscription, closed};
use crate::ServiceError;
use ito_ports::{
    acceptance::Scope,
    watch::{StatusKey, WatchStore},
};

impl<S: WatchStore> Subscription<'_, S> {
    /// Check current observations against the last acknowledged cursor
    /// in one store read. An error closes the stream with that cursor intact.
    pub fn visible_statuses(
        &mut self,
        scope: Scope,
        keys: &[StatusKey],
    ) -> Result<Vec<StatusKey>, ServiceError> {
        let visible = self.read_statuses(scope, keys);
        if visible.is_err() {
            self.close();
        }
        visible
    }

    fn read_statuses(
        &self,
        scope: Scope,
        keys: &[StatusKey],
    ) -> Result<Vec<StatusKey>, ServiceError> {
        self.check_scope(scope)?;
        let visible = self.store.visible_statuses(
            scope,
            self.applied.filter(),
            self.applied.scanned(),
            keys,
        )?;
        if self.is_cancelled() {
            return Err(closed());
        }
        Ok(visible)
    }
}
