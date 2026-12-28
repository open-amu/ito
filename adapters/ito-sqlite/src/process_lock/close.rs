//! A certified handoff with no surviving writer obligations preserves the
//! lower bound for Ready executions that have yet to acquire their writer.

use super::{ProcessLock, Store};
use crate::{Result, StoreError};
use std::sync::Arc;

impl ProcessLock {
    /// Cancel failed startup only after closing the store and only before
    /// the very first session registration. No new backend could have
    /// started. Preserve the previous process's coverage for the next open.
    /// On Busy retain the lock and use ordinary shutdown instead.
    pub fn cancel_startup(&self) -> Result<()> {
        self.check_process()?;
        let mut held = self.held.lock().map_err(|_| StoreError::Closed)?;
        let owner = held.as_ref().ok_or(StoreError::Closed)?;
        if owner.registered || !matches!(owner.store, Store::Closed) {
            return Err(StoreError::Busy);
        }
        let unused = held.take();
        drop(held);
        drop(unused);
        Ok(())
    }

    /// After successful [`ito_ports::shutdown::ShutdownStore`] finalization,
    /// release the process lock. Retry Busy after every registration returns.
    /// A clean handoff retaining active bindings ends coverage for existing
    /// executions. A changed lock record prevents orderly release.
    /// A plain database close never permits an early release.
    pub fn close(&self) -> Result<()> {
        self.check_process()?;
        let held = self.held.lock().map_err(|_| StoreError::Closed)?;
        let Some(owner) = held.as_ref() else {
            return Ok(());
        };
        let Store::Certified { bindings } = owner.store else {
            return Err(StoreError::Busy);
        };
        if !owner.active.is_empty() {
            return Err(StoreError::Busy);
        }
        let file = Arc::clone(&owner.file);
        drop(held);
        file.check()?;
        // A stopped writer with a retained binding could otherwise appear
        // to have died on a subsequent open in this very process.
        if bindings != 0 {
            file.invalidate()?;
        }
        *self.held.lock().map_err(|_| StoreError::Closed)? = None;
        Ok(())
    }
}
