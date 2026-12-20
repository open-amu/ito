//! Report failures per task so one blocked session cannot stall other owners.

use std::num::NonZeroU16;

use ito_domain::TaskId;
use ito_engine::recovery::classify;
use ito_ports::{
    control::ControlStore,
    delivery::DeliveryStore,
    recovery::{RecoveryDriver, RecoveryStore},
    session::DriverResolver,
    store::StoreFailure,
};

use super::{Recovered, Recovery, RecoveryState};
use crate::{Controls, Delivery, WorkerError, delivery::snapshot, routing::resolve};

impl<S, R> Recovery<'_, S, R>
where
    S: RecoveryStore + DeliveryStore + ControlStore,
    R: DriverResolver<Driver: RecoveryDriver> + ?Sized,
{
    /// Start with None and stop at an empty page. A page-wide read or
    /// budget failure returns an outer error. Retry a smaller page on Busy.
    /// An individual owner's failure is returned alongside that owner's cursor.
    pub fn recover_page(
        &self,
        after: Option<TaskId>,
        limit: NonZeroU16,
    ) -> Result<Vec<Recovered>, WorkerError> {
        let bytes = usize::from(limit.get())
            .checked_mul(size_of::<TaskId>() + size_of::<Recovered>())
            .ok_or(StoreFailure::OutOfRange)?;
        let mut permit = self.scheduler.urgent(bytes)?;
        let ids = self.store.recovery_page(self.history, after, limit)?;
        let mut page = Vec::with_capacity(ids.len());
        for task in ids {
            let outcome = self.recover_one(task);
            if let Err(errors) = &outcome {
                permit.include(errors)?;
            }
            page.push(Recovered {
                task,
                state: outcome,
            });
        }
        Ok(page)
    }

    fn recover_one(&self, task: TaskId) -> Result<RecoveryState, Vec<WorkerError>> {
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
        let mut errors = Vec::new();
        match delivery.pending(task) {
            Ok(keys) => {
                for key in keys {
                    if let Err(error) = delivery.inventory(key) {
                        errors.push(error);
                    }
                }
            }
            Err(error) => errors.push(error),
        }
        // Inventory can establish new lifetimes. Never plan from the old set.
        match current() {
            Ok(facts) => {
                for binding in facts.task.writers().bindings() {
                    if let Err(error) = controls.drive(binding) {
                        errors.push(error);
                    }
                }
            }
            Err(error) => errors.push(error),
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        if self.release(task).map_err(|e| vec![e])? {
            return Ok(RecoveryState::Released);
        }
        Ok(classify(&current().map_err(|e| vec![e])?))
    }
}
