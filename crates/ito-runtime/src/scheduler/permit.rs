//! The last owner returns message, byte and instance reservations together.
//! A borrowed drain slot cannot outlive the request holding it.

use super::{Lane, Scheduler, control::selection_dispatch_bytes};
use ito_domain::{Binding, InstanceId};
use ito_ports::{files::SelectionAdmission, store::StoreFailure};
use std::sync::PoisonError;

/// The sole owner of these charges. A driver cannot release its own permit.
pub(crate) struct Permit {
    scheduler: Scheduler,
    lane: Lane,
    bytes: usize,
    instance: Option<InstanceId>,
}

impl Permit {
    pub(super) fn acquire(
        scheduler: &Scheduler,
        lane: Lane,
        bytes: usize,
        instance: Option<InstanceId>,
    ) -> Result<Self, StoreFailure> {
        scheduler
            .ledger()?
            .acquire(scheduler.0.limits, lane, bytes, instance)?;
        Ok(Self {
            scheduler: scheduler.clone(),
            lane,
            bytes,
            instance,
        })
    }

    // The urgent queue carries only a reference. One independent file
    // workspace holds the pinned manifest until the release transaction
    // finishes, even when ordinary requests occupy their full byte budget.
    pub(crate) fn file_drain(&self) -> Result<DrainSlot<'_>, StoreFailure> {
        let mut ledger = self.scheduler.ledger()?;
        if ledger.file_drain {
            return Err(StoreFailure::Busy);
        }
        ledger.file_drain = true;
        Ok(DrainSlot(&self.scheduler.0))
    }

    // Share, control and checkpoint changes must not overtake each
    // other. Keep only the binding identity across calls, never a mutex.
    pub(crate) fn binding_turn(
        &mut self,
        binding: Binding,
    ) -> Result<BindingTurn<'_>, StoreFailure> {
        let mut ledger = self.scheduler.ledger()?;
        if ledger.sealed {
            return Err(StoreFailure::Closed);
        }
        if ledger.sending.contains(&binding) || ledger.sending.len() >= ledger.used().messages {
            return Err(StoreFailure::Busy);
        }
        ledger.sending.push(binding);
        drop(ledger);
        Ok(BindingTurn {
            permit: self,
            binding,
        })
    }

    pub(crate) fn driver_turn(&self, instance: InstanceId) -> Result<DriverTurn<'_>, StoreFailure> {
        if self.instance.is_some() {
            return Err(StoreFailure::InvalidPlan);
        }
        self.scheduler
            .ledger()?
            .begin_call(self.scheduler.0.limits, self.lane, instance)?;
        Ok(DriverTurn {
            permit: self,
            instance,
        })
    }

    pub(crate) fn belongs_to(&self, scheduler: &Scheduler) -> bool {
        std::sync::Arc::ptr_eq(&self.scheduler.0, &scheduler.0)
    }

    pub(crate) fn check_open(&self) -> Result<(), StoreFailure> {
        self.scheduler.check_open()
    }

    // Dispatch happens after acceptance. Check the peak of the two phases
    // without holding both reservations or charging a replay for a new send.
    pub(crate) fn check_selection_budget(
        &self,
        admission: &SelectionAdmission,
        width: usize,
    ) -> Result<(), StoreFailure> {
        match admission {
            SelectionAdmission::Fresh { .. } => self.scheduler.0.limits.check_bytes(
                Lane::Ordinary,
                self.bytes.max(selection_dispatch_bytes(width)?),
            ),
            SelectionAdmission::Replay(_) | SelectionAdmission::Missing => Ok(()),
        }
    }

    // Charge the allocation, including unused capacity. A response that
    // exceeds the budget cannot enter the writer queue.
    pub(crate) fn include<T>(&mut self, values: &Vec<T>) -> Result<(), StoreFailure> {
        let extra = values
            .capacity()
            .checked_mul(size_of::<T>())
            .ok_or(StoreFailure::OutOfRange)?;
        self.charge(extra)
    }

    pub(crate) fn charge(&mut self, extra: usize) -> Result<(), StoreFailure> {
        let total = self
            .bytes
            .checked_add(extra)
            .ok_or(StoreFailure::OutOfRange)?;
        self.scheduler.0.limits.check_bytes(self.lane, total)?;
        self.scheduler
            .ledger()?
            .include(self.scheduler.0.limits, self.lane, self.bytes, total)?;
        self.bytes = total;
        Ok(())
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let shared = &self.scheduler.0;
        let mut ledger = shared.ledger.lock().unwrap_or_else(PoisonError::into_inner);
        ledger.release(shared.limits, self.lane, self.bytes, self.instance);
        if ledger.sealed && ledger.used().messages == 0 {
            shared.drained.notify_all();
        }
    }
}

/// One exclusive sender on the admitted binding, bounded by live requests.
/// Drop releases the identity on success, cancellation or failure. Read-only
/// control inspection and unrelated bindings retain their own budgets.
#[must_use = "keep the binding reserved through the send"]
pub(crate) struct BindingTurn<'a> {
    permit: &'a mut Permit,
    binding: Binding,
}

impl BindingTurn<'_> {
    // Reserve before reading the task, then charge this same message
    // for the actual selection. No second queue entry is required.
    pub(crate) fn permit(&mut self) -> &mut Permit {
        self.permit
    }
}

impl Drop for BindingTurn<'_> {
    fn drop(&mut self) {
        let mut ledger = self
            .permit
            .scheduler
            .0
            .ledger
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = ledger.sending.iter().position(|key| *key == self.binding) {
            ledger.sending.swap_remove(index);
        }
    }
}

/// One instance slot borrowed from a live workspace for a single call.
/// Drop it on every return path so an urgent stop can run between polls.
pub(crate) struct DriverTurn<'a> {
    permit: &'a Permit,
    instance: InstanceId,
}
impl Drop for DriverTurn<'_> {
    fn drop(&mut self) {
        self.permit
            .scheduler
            .0
            .ledger
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .finish_call(self.permit.lane, self.instance);
    }
}

/// The one file workspace belongs to a live request. Dropping it
/// releases no file lease and wakes all contenders, even on unwind.
pub(crate) struct DrainSlot<'a>(&'a super::Shared);

impl Drop for DrainSlot<'_> {
    fn drop(&mut self) {
        let mut ledger = self.0.ledger.lock().unwrap_or_else(PoisonError::into_inner);
        ledger.file_drain = false;
        self.0.drained.notify_all();
    }
}

/// A profile has one external directory walk and one copy buffer at a time.
/// The ordinary permit makes shutdown wait through inspection, including
/// when the source has already been released.
pub(crate) struct ExportSlot(Permit);

impl Scheduler {
    pub(crate) fn export_slot(&self) -> Result<ExportSlot, StoreFailure> {
        // Two 64 KiB blocks plus the directory walk and publication record.
        // Charge clone admission separately for its brief layout lookup.
        // A retained layout reservation would starve the direct reader.
        let permit = self.ordinary(256 * 1024)?;
        let mut ledger = self.ledger()?;
        if ledger.exporting {
            return Err(StoreFailure::Busy);
        }
        ledger.exporting = true;
        Ok(ExportSlot(permit))
    }
}

impl Drop for ExportSlot {
    fn drop(&mut self) {
        self.0
            .scheduler
            .0
            .ledger
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .exporting = false;
    }
}
