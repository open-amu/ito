//! A managed shutdown may seal only the writer set it just inspected.
//! Track commands and new send grants separately from queued requests,
//! outstanding replies and readers, which can drain after the seal.

#[cfg(test)]
mod tests;

use super::{Ledger, Scheduler};
use ito_ports::store::StoreFailure;
use std::sync::PoisonError;

#[derive(Default)]
pub(super) struct Admissions {
    started: u64,
    active: usize,
}

#[must_use = "keep the admission until the command or send grant has finished"]
pub(crate) struct AdmissionGuard<'a> {
    scheduler: &'a Scheduler,
}

impl Scheduler {
    /// Check again when executing, even for a previously reserved request.
    /// This guard holds no mutex across a store, filesystem or driver call.
    pub(crate) fn begin_admission(&self) -> Result<AdmissionGuard<'_>, StoreFailure> {
        let mut ledger = self.ledger()?;
        if ledger.sealed {
            return Err(StoreFailure::Closed);
        }
        let admissions = &mut ledger.admissions;
        admissions.started = admissions
            .started
            .checked_add(1)
            .ok_or(StoreFailure::OutOfRange)?;
        // Each executing command or grant already owns a bounded permit.
        admissions.active += 1;
        Ok(AdmissionGuard { scheduler: self })
    }

    /// A command that started *and finished* during inspection invalidates
    /// the snapshot even when the active count is back at zero.
    pub(crate) fn seal_after<E: From<StoreFailure>>(
        &self,
        inspect: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), E> {
        let before = self.ledger()?.idle_admissions()?;
        inspect()?;
        let mut ledger = self.ledger()?;
        if ledger.idle_admissions()? != before {
            return Err(StoreFailure::Busy.into());
        }
        ledger.sealed = true;
        self.0.drained.notify_all();
        Ok(())
    }
}

impl Ledger {
    fn idle_admissions(&self) -> Result<u64, StoreFailure> {
        if self.sealed {
            return Err(StoreFailure::Closed);
        }
        if self.admissions.active != 0 {
            return Err(StoreFailure::Busy);
        }
        Ok(self.admissions.started)
    }
}

impl Drop for AdmissionGuard<'_> {
    fn drop(&mut self) {
        let shared = &self.scheduler.0;
        let mut ledger = shared.ledger.lock().unwrap_or_else(PoisonError::into_inner);
        ledger.admissions.active -= 1;
    }
}
