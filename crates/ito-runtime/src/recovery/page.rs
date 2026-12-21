//! Report failures per task so one blocked session cannot stall other owners.

#[cfg(test)]
mod tests;

use std::num::NonZeroU16;

use ito_domain::{Binding, TaskId};
use ito_engine::recovery::classify;
use ito_ports::{
    control::{ControlStore, Progress},
    delivery::DeliveryStore,
    recovery::{RecoveryDriver, RecoveryStore},
    session::DriverResolver,
    store::StoreFailure,
};

use super::{Recovered, Recovery, RecoveryState};
use crate::{
    Controls, Delivery, WorkerError, delivery::snapshot, routing::resolve, scheduler::Permit,
};

// A rejected report carries a boxed copy of the complete issued action.
// Reserve that key before any operation that may have to return it.
const FAILURE_BYTES: usize = size_of::<WorkerError>() + size_of::<ito_ports::control::Action>();

impl<S, R> Recovery<'_, S, R>
where
    S: RecoveryStore + DeliveryStore + ControlStore,
    R: DriverResolver<Driver: RecoveryDriver> + ?Sized,
{
    /// Start with None and stop at an empty page. An outer error means no
    /// owner was processed. Retry a smaller page on Busy. A full error
    /// budget can end the page early. Retry failed owners separately and
    /// resume the scan after the last returned task, even for a short page.
    /// Use [`Self::recover_page_with_progress`] for per-binding scheduling.
    pub fn recover_page(
        &self,
        after: Option<TaskId>,
        limit: NonZeroU16,
    ) -> Result<Vec<Recovered>, WorkerError> {
        self.recover_page_with_progress(after, limit, |_, _| {})
    }

    /// Scan one page under the same budget as [`Self::recover_page`].
    /// Observe each successful control step after its permit is released,
    /// even if another binding fails. Enqueue [`Progress::Paging`] promptly
    /// and back off on [`Progress::Stopping`]. Do not poll inside the callback.
    /// Route [Progress::SelectionRequired] to [Controls::drive_selection]
    /// with the original root, without sending through ordinary control.
    /// These hints convey no dispatch authority. The store owns pending work.
    pub fn recover_page_with_progress(
        &self,
        after: Option<TaskId>,
        limit: NonZeroU16,
        mut observe: impl FnMut(Binding, Progress),
    ) -> Result<Vec<Recovered>, WorkerError> {
        let bytes = usize::from(limit.get())
            .checked_mul(size_of::<TaskId>() + size_of::<Recovered>())
            .and_then(|bytes| bytes.checked_add(FAILURE_BYTES))
            .ok_or(StoreFailure::OutOfRange)?;
        let mut permit = self.scheduler.urgent(bytes)?;
        let ids = self.store.recovery_page(self.history, after, limit)?;
        let mut page = Vec::with_capacity(ids.len());
        // A successful owner leaves the prepaid first error slot unused.
        let mut spare = true;
        for task in ids {
            if !spare && permit.charge(FAILURE_BYTES).is_err() {
                break;
            }
            let outcome = self.recover_one(task, &mut permit, &mut observe);
            spare = outcome.is_ok();
            page.push(Recovered {
                task,
                state: outcome,
            });
        }
        Ok(page)
    }

    fn recover_one(
        &self,
        task: TaskId,
        permit: &mut Permit,
        observe: &mut impl FnMut(Binding, Progress),
    ) -> Result<RecoveryState, Vec<WorkerError>> {
        let current = || snapshot(self.store, self.history, task);
        let session = current().map_err(|e| vec![e])?.task.execution().session;
        let driver = match resolve(self.source, session) {
            Ok(driver) => driver,
            Err(WorkerError::DriverNotBuilt(missing)) => {
                return Ok(RecoveryState::DriverNotBuilt(missing));
            }
            Err(error) => return Err(vec![error]),
        };

        // Pin one authenticated driver for this owner. A corrupt reply
        // must not prevent stopping the other verified writers.
        let delivery = Delivery::new(self.store, self.history, driver, self.scheduler);
        let controls = Controls::new(self.store, self.history, driver, self.scheduler);
        let mut failures = Failures {
            permit,
            errors: Vec::new(),
        };
        if let Some(keys) = failures.run(|| delivery.pending(task))? {
            for key in keys {
                failures.run(|| delivery.inventory(key))?;
            }
        }
        // Inventory can establish new lifetimes. Never plan from the old set.
        if let Some(facts) = failures.run(current)? {
            for binding in facts.task.writers().bindings() {
                if let Some(progress) = failures.run(|| controls.drive(binding))? {
                    observe(binding, progress);
                }
            }
        }
        if !failures.errors.is_empty() {
            return Err(failures.errors);
        }
        if self.release(task).map_err(|e| vec![e])? {
            return Ok(RecoveryState::Released);
        }
        Ok(classify(&current().map_err(|e| vec![e])?))
    }
}

// Never start a control whose RetryInspection key might have to be discarded.
// A failed step consumes one slot. Further steps can reuse the next slot until
// another failure occurs. Unstarted work stays with the durable owner.
struct Failures<'a> {
    permit: &'a mut Permit,
    errors: Vec<WorkerError>,
}

impl Failures<'_> {
    fn run<T>(
        &mut self,
        step: impl FnOnce() -> Result<T, WorkerError>,
    ) -> Result<Option<T>, Vec<WorkerError>> {
        if !self.errors.is_empty() && self.errors.len() == self.errors.capacity() {
            if self.permit.charge(FAILURE_BYTES).is_err() {
                return Err(std::mem::take(&mut self.errors));
            }
            self.errors.reserve_exact(1);
        }
        match step() {
            Ok(value) => Ok(Some(value)),
            Err(error) => {
                self.errors.reserve_exact(1);
                self.errors.push(error);
                Ok(None)
            }
        }
    }
}
