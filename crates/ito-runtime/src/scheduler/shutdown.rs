//! After all other work has drained, lend the same limits to one exclusive
//! shutdown coordinator. Its private permits cannot reopen a public lane.

use super::{Permit, Scheduler};
use ito_ports::store::StoreFailure;
use std::sync::atomic::Ordering;

pub(crate) struct ShutdownBudget {
    parent: Scheduler,
    pub(crate) workspace: Scheduler,
    _retained: Permit,
}

impl Scheduler {
    pub(crate) fn check_writers(&self, count: usize) -> Result<(), StoreFailure> {
        if count > self.0.limits.total.messages {
            return Err(StoreFailure::OutOfRange);
        }
        Ok(())
    }

    pub(crate) fn shutdown_budget(&self, retained: usize) -> Result<ShutdownBudget, StoreFailure> {
        let ledger = self.ledger()?;
        if !ledger.sealed || ledger.used().messages != 0 {
            return Err(StoreFailure::Busy);
        }
        drop(ledger);
        // Retained locks cannot drain before the final checkpoint. Treat
        // an oversized sum as a hard limit, not temporary contention.
        let mut limits = self.0.limits;
        let free = limits
            .total
            .bytes
            .checked_sub(retained)
            .ok_or(StoreFailure::OutOfRange)?;
        limits.ordinary.bytes = limits.ordinary.bytes.min(free);
        let workspace = Scheduler::new(limits);
        let charge = workspace.urgent(retained)?;
        self.0
            .retiring
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map_err(|_| StoreFailure::Busy)?;
        Ok(ShutdownBudget {
            parent: self.clone(),
            workspace,
            _retained: charge,
        })
    }
}

impl Drop for ShutdownBudget {
    fn drop(&mut self) {
        self.parent.0.retiring.store(false, Ordering::Release);
    }
}
