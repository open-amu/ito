//! Returning an unused startup reservation preserves its predecessor's
//! coverage. A certified handoff instead ends that coverage permanently.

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
    /// A plain database close never permits an early release.
    pub fn close(&self) -> Result<()> {
        self.check_process()?;
        let held = self.held.lock().map_err(|_| StoreError::Closed)?;
        let Some(owner) = held.as_ref() else {
            return Ok(());
        };
        if !matches!(owner.store, Store::Certified) || !owner.active.is_empty() {
            return Err(StoreError::Busy);
        }
        let file = Arc::clone(&owner.file);
        drop(held);
        // The host may still be alive when another owner opens this profile.
        // Never turn an orderly handoff into a claim that the process died.
        file.invalidate()?;
        *self.held.lock().map_err(|_| StoreError::Closed)? = None;
        Ok(())
    }
}
