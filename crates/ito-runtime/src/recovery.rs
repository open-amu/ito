//! Bounded startup and reconnection work. A survey covers the whole profile.
//! Each task is reconciled against its own session without reissuing creates.

mod page;

use ito_domain::{TaskId, TransitionError};
use ito_engine::PlanError;
use ito_ports::{
    delivery::DeliveryStore,
    recovery::{RecoveryStore, RecoverySurvey},
    store::{CommitPlan, History},
};

use crate::scheduler::Scheduler;
use crate::{WorkerError, delivery::snapshot};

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
/// a [`ito_ports::session::DriverResolver`] can drive a page and only a [`RecoverySurvey`] can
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
/// use ito_runtime::{Recovery, scheduler::Scheduler};
/// fn verify<S: RecoveryStore + DeliveryStore + ControlStore>(
///     store: &S, history: History, survey: &dyn RecoverySurvey,
/// ) {
///     let scheduler = Scheduler::default();
///     let worker = Recovery::new(store, history, survey, &scheduler);
///     let _ = worker.verify_restore();
/// }
/// ```
///
/// ```compile_fail
/// use ito_ports::{
///     control::ControlStore, delivery::DeliveryStore,
///     recovery::{RecoveryStore, RecoverySurvey}, store::History,
/// };
/// use ito_runtime::{Recovery, scheduler::Scheduler};
/// fn verify<S: RecoveryStore + DeliveryStore + ControlStore>(
///     store: &S, history: History, survey: &dyn RecoverySurvey,
/// ) {
///     let scheduler = Scheduler::default();
///     let worker = Recovery::new(store, history, survey, &scheduler);
///     let _ = worker.verify_restore();
///     let _ = worker.recover_page(None, std::num::NonZeroU16::MIN);
/// }
/// ```
pub struct Recovery<'a, S, R: ?Sized> {
    store: &'a S,
    history: History,
    source: &'a R,
    scheduler: &'a Scheduler,
}

impl<'a, S: RecoveryStore, R: ?Sized> Recovery<'a, S, R> {
    /// Bind recovery to the history and capabilities available for this pass.
    pub fn new(store: &'a S, history: History, source: &'a R, scheduler: &'a Scheduler) -> Self {
        Self {
            store,
            history,
            source,
            scheduler,
        }
    }
}

impl<S: RecoveryStore, R: RecoverySurvey + ?Sized> Recovery<'_, S, R> {
    /// Survey the entire profile outside the writer. An inconclusive survey
    /// keeps the barrier closed even for tasks created after restoration.
    pub fn verify_restore(&self) -> Result<bool, WorkerError> {
        let mut permit = self.scheduler.urgent(size_of::<History>())?;
        let Some(watermark) = self.store.recovery_watermark(self.history)? else {
            return Ok(true);
        };
        let Some(inventory) = self.source.survey(self.history) else {
            return Ok(false);
        };
        permit.include(&inventory.sessions)?;
        permit.include(&inventory.writers)?;
        Ok(self
            .store
            .verify_inventory(self.history, watermark, inventory)?)
    }
}

impl<S: RecoveryStore + DeliveryStore, R: ?Sized> Recovery<'_, S, R> {
    /// Release a drained claim while retaining the tombstone, receipts and
    /// all user files. False means the call made no new release.
    pub fn release(&self, task: TaskId) -> Result<bool, WorkerError> {
        let _permit = self.scheduler.urgent(size_of::<TaskId>())?;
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
