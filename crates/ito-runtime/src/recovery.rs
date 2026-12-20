//! Bounded startup and reconnection work. A survey covers the whole profile.
//! Each task is reconciled against its own session without reissuing creates.

use std::{num::NonZeroU16, sync::Arc};

use ito_domain::{TaskId, TransitionError};
use ito_engine::{PlanError, recovery::classify};
use ito_ports::{
    control::ControlStore,
    delivery::DeliveryStore,
    recovery::{RecoveryDriver, RecoveryStore, RecoverySurvey},
    session::DriverResolver,
    store::{CommitPlan, History},
};

use crate::{Controls, Delivery, WorkerError, delivery::snapshot, routing::resolve};

pub use ito_engine::recovery::RecoveryState;

/// One task's outcome. Failures preserve its cursor and every outstanding
/// inspection key so other owners can make progress in the same page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recovered {
    /// Resume the next page after the last task returned.
    pub task: TaskId,
    /// Recheck successful scheduling hints before acting on them.
    pub state: Result<RecoveryState, Vec<WorkerError>>,
}

/// Profile-wide recovery and final handoff of drained output claims.
pub struct Recovery<S> {
    store: Arc<S>,
    history: History,
}

impl<S: RecoveryStore> Recovery<S> {
    /// Bind recovery to the history that scheduled it.
    pub fn new(store: Arc<S>, history: History) -> Self {
        Self { store, history }
    }

    /// Survey the entire profile outside the writer. An inconclusive survey
    /// keeps the barrier closed even for tasks created after restoration.
    pub fn verify_restore(&self, survey: &dyn RecoverySurvey) -> Result<bool, WorkerError> {
        let Some(watermark) = self.store.recovery_watermark(self.history)? else {
            return Ok(true);
        };
        let Some(inventory) = survey.survey(self.history) else {
            return Ok(false);
        };
        Ok(self
            .store
            .verify_inventory(self.history, watermark, inventory)?)
    }
}

impl<S: RecoveryStore + DeliveryStore> Recovery<S> {
    /// Release a drained claim while retaining the tombstone, receipts and
    /// all user files. False means the call made no new release.
    pub fn release(&self, task: TaskId) -> Result<bool, WorkerError> {
        let current = snapshot(self.store.as_ref(), self.history, task)?;
        if current.recovery_required {
            return Ok(false);
        }
        match CommitPlan::release(&current.task) {
            Ok(plan) => Ok(self.store.release_claim(self.history, plan)?),
            Err(TransitionError::NotReady) => Ok(false),
            Err(other) => Err(PlanError::from(other).into()),
        }
    }
}

impl<S: RecoveryStore + DeliveryStore + ControlStore> Recovery<S> {
    /// Start with None and stop at an empty page. Only failure to enumerate
    /// the page returns an outer error. Schedule further passes for due work.
    pub fn recover_page(
        &self,
        after: Option<TaskId>,
        limit: NonZeroU16,
        drivers: &(impl DriverResolver<Driver: RecoveryDriver> + ?Sized),
    ) -> Result<Vec<Recovered>, WorkerError> {
        let ids = self.store.recovery_page(self.history, after, limit)?;
        let delivery = Delivery::new(Arc::clone(&self.store), self.history);
        let controls = Controls::new(Arc::clone(&self.store), self.history);
        let mut page = Vec::with_capacity(ids.len());
        for task in ids {
            let state = self.recover_one(task, drivers, &delivery, &controls);
            page.push(Recovered { task, state });
        }
        Ok(page)
    }

    fn recover_one(
        &self,
        id: TaskId,
        drivers: &(impl DriverResolver<Driver: RecoveryDriver> + ?Sized),
        delivery: &Delivery<S>,
        controls: &Controls<S>,
    ) -> Result<RecoveryState, Vec<WorkerError>> {
        let current = || snapshot(self.store.as_ref(), self.history, id);
        let session = current().map_err(|e| vec![e])?.task.execution().session;
        let driver = match resolve(drivers, session) {
            Ok(driver) => driver,
            Err(WorkerError::DriverNotBuilt(missing)) => {
                return Ok(RecoveryState::DriverNotBuilt(missing));
            }
            Err(error) => return Err(vec![error]),
        };

        // Pin one authenticated driver for this owner. A corrupt reply
        // must not prevent stopping the other verified writers.
        let mut errors = Vec::new();
        match delivery.pending(id) {
            Ok(keys) => {
                for key in keys {
                    if let Err(error) = delivery.inventory(key, driver) {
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
                    if let Err(error) = controls.drive(binding, driver) {
                        errors.push(error);
                    }
                }
            }
            Err(error) => errors.push(error),
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        if self.release(id).map_err(|e| vec![e])? {
            return Ok(RecoveryState::Released);
        }
        Ok(classify(&current().map_err(|e| vec![e])?))
    }
}
