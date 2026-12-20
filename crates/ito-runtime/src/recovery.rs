//! Bounded startup and reconnection work. A survey covers the whole profile.
//! Each task is reconciled against its own session without reissuing creates.

use std::num::NonZeroU16;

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
///
/// The host lends its store and a source of facts for this pass. Only
/// a [`DriverResolver`] can drive a page and only a [`RecoverySurvey`] can
/// verify a restored profile. Neither capability grants the other. Dropping
/// the worker leaves all durable obligations with the host.
///
/// A survey-only host can verify a backup without access to any drivers.
///
/// ```
/// use ito_ports::{
///     control::ControlStore, delivery::DeliveryStore,
///     recovery::{RecoveryStore, RecoverySurvey}, store::History,
/// };
/// use ito_runtime::Recovery;
/// fn verify<S: RecoveryStore + DeliveryStore + ControlStore>(
///     store: &S, history: History, survey: &dyn RecoverySurvey,
/// ) {
///     let worker = Recovery::new(store, history, survey);
///     let _ = worker.verify_restore();
/// }
/// ```
///
/// ```compile_fail
/// use ito_ports::{
///     control::ControlStore, delivery::DeliveryStore,
///     recovery::{RecoveryStore, RecoverySurvey}, store::History,
/// };
/// use ito_runtime::Recovery;
/// fn verify<S: RecoveryStore + DeliveryStore + ControlStore>(
///     store: &S, history: History, survey: &dyn RecoverySurvey,
/// ) {
///     let worker = Recovery::new(store, history, survey);
///     let _ = worker.verify_restore();
///     let _ = worker.recover_page(None, std::num::NonZeroU16::MIN);
/// }
/// ```
pub struct Recovery<'a, S, R: ?Sized> {
    store: &'a S,
    history: History,
    source: &'a R,
}

impl<'a, S: RecoveryStore, R: ?Sized> Recovery<'a, S, R> {
    /// Bind recovery to the history and capabilities available for this pass.
    pub fn new(store: &'a S, history: History, source: &'a R) -> Self {
        Self {
            store,
            history,
            source,
        }
    }
}

impl<S: RecoveryStore, R: RecoverySurvey + ?Sized> Recovery<'_, S, R> {
    /// Survey the entire profile outside the writer. An inconclusive survey
    /// keeps the barrier closed even for tasks created after restoration.
    pub fn verify_restore(&self) -> Result<bool, WorkerError> {
        let Some(watermark) = self.store.recovery_watermark(self.history)? else {
            return Ok(true);
        };
        let Some(inventory) = self.source.survey(self.history) else {
            return Ok(false);
        };
        Ok(self
            .store
            .verify_inventory(self.history, watermark, inventory)?)
    }
}

impl<S: RecoveryStore + DeliveryStore, R: ?Sized> Recovery<'_, S, R> {
    /// Release a drained claim while retaining the tombstone, receipts and
    /// all user files. False means the call made no new release.
    pub fn release(&self, task: TaskId) -> Result<bool, WorkerError> {
        let current = snapshot(self.store, self.history, task)?;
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

impl<S, R> Recovery<'_, S, R>
where
    S: RecoveryStore + DeliveryStore + ControlStore,
    R: DriverResolver<Driver: RecoveryDriver> + ?Sized,
{
    /// Start with None and stop at an empty page. Only failure to enumerate
    /// the page returns an outer error. Schedule further passes for due work.
    pub fn recover_page(
        &self,
        after: Option<TaskId>,
        limit: NonZeroU16,
    ) -> Result<Vec<Recovered>, WorkerError> {
        let ids = self.store.recovery_page(self.history, after, limit)?;
        let mut page = Vec::with_capacity(ids.len());
        for task in ids {
            page.push(Recovered {
                task,
                state: self.recover_one(task),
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
        let delivery = Delivery::new(self.store, self.history, driver);
        let controls = Controls::new(self.store, self.history, driver);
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
