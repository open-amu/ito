//! Registration precedes every managed writer grant. A weak reference lets
//! the store observe the owner without taking over the process lock.

mod review;
pub use review::{ExitReview, HolderStart};

use super::{Owner, ProcessLock, Store};
use crate::{Result, SqliteStore, StoreError};
use ito_domain::Session;
use std::{
    process,
    sync::{Arc, Mutex, Weak},
};

pub(crate) struct Authority {
    owner_pid: u32,
    held: Weak<Mutex<Option<Owner>>>,
}

impl Authority {
    pub(super) fn new(lock: &ProcessLock) -> Self {
        Self {
            owner_pid: lock.owner_pid,
            held: Arc::downgrade(&lock.held),
        }
    }

    fn with_owner<T>(&self, action: impl FnOnce(&mut Owner) -> Result<T>) -> Result<T> {
        if self.owner_pid != process::id() {
            return Err(StoreError::Unauthorized);
        }
        let gate = self.held.upgrade().ok_or(StoreError::Closed)?;
        let mut held = gate.lock().map_err(|_| StoreError::Closed)?;
        action(held.as_mut().ok_or(StoreError::Closed)?)
    }

    // Observe the bounded set before reading a seal. This can qualify
    // historical totals but cannot prove ownership for an external action.
    pub(crate) fn registrations(&self) -> Result<Vec<Session>> {
        self.with_owner(|owner| Ok(owner.active.clone()))
    }

    pub(crate) fn certified(&self) {
        let _ = self.with_owner(|owner| {
            owner.store = Store::Certified;
            Ok(())
        });
    }

    pub(crate) fn closed(&self) {
        let _ = self.with_owner(|owner| {
            if matches!(owner.store, Store::Open) {
                owner.store = Store::Closed;
            }
            Ok(())
        });
    }
}

impl Drop for Authority {
    fn drop(&mut self) {
        self.closed();
    }
}

impl SqliteStore {
    pub(crate) fn check_process_registration(&self, session: Session) -> Result<()> {
        let Some(process) = &self.process else {
            return Ok(());
        };
        let file = process.with_owner(|owner| {
            if !matches!(owner.store, Store::Open) || !owner.active.contains(&session) {
                return Err(StoreError::Unauthorized);
            }
            Ok(Arc::clone(&owner.file))
        })?;
        file.check()
    }
}
