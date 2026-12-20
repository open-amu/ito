//! A single generation per profile replaces per-subscriber notification queues.

use std::{
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

use ito_ports::watch::Capacity;

use crate::{Result, StoreError};

#[derive(Default)]
struct Shared {
    generation: Mutex<u64>,
    changed: Condvar,
    capacity: Capacity,
}

#[derive(Clone, Default)]
pub(crate) struct Signal(Arc<Shared>);

impl Signal {
    pub(super) fn capacity(&self) -> &Capacity {
        &self.0.capacity
    }

    pub(crate) fn notify(&self) {
        if let Ok(mut ticket) = self.0.generation.lock() {
            if let Some(next) = ticket.checked_add(1) {
                *ticket = next;
            }
            self.0.changed.notify_all();
        }
    }

    pub(super) fn register(&self) -> Result<u64> {
        let ticket = *self.0.generation.lock().map_err(|_| StoreError::Closed)?;
        if ticket == u64::MAX {
            return Err(StoreError::OutOfRange);
        }
        Ok(ticket)
    }

    pub(super) fn wait(&self, registered: u64, timeout: Duration) -> Result<()> {
        let ticket = self.0.generation.lock().map_err(|_| StoreError::Closed)?;
        let _wait = self
            .0
            .changed
            .wait_timeout_while(ticket, timeout, |value| *value == registered)
            .map_err(|_| StoreError::Closed)?;
        Ok(())
    }
}
