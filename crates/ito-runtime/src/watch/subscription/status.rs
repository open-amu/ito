//! Fresh status reads share the subscription's grant and filter. They
//! cannot acknowledge a queued change or extend an expired replay chain.

use super::{Subscription, closed};
use crate::ServiceError;
use ito_ports::{
    acceptance::Scope,
    watch::{StatusKey, VisibleStatus, WatchStore},
};

impl<S: WatchStore> Subscription<'_, S> {
    /// Check current observations against the last acknowledged cursor
    /// and read their exact records together. A record may be newer than
    /// the polled batch. A busy shared read can be repeated here. Rebuild
    /// an expired shared stream. Other errors disconnect it.
    pub fn visible_statuses(
        &mut self,
        scope: Scope,
        keys: &[StatusKey],
    ) -> Result<Vec<VisibleStatus>, ServiceError> {
        self.read_statuses(scope, keys)
            .map_err(|error| self.read_failure(error))
    }

    fn read_statuses(
        &self,
        scope: Scope,
        keys: &[StatusKey],
    ) -> Result<Vec<VisibleStatus>, ServiceError> {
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
