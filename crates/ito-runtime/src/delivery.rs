//! One delivery step at a time. A driver call is never inside a transaction.
//! A failed or ambiguous commit cannot grant permission to call the driver.

mod evidence;

use ito_domain::{CreateAttempt, TaskId};
use ito_engine::{PlanError, plan_dispatch};
use ito_ports::{
    delivery::{CreateDriver, CreateEvidence, DeliverySnapshot, DeliveryStore},
    session::DriverResolver,
    store::{History, StoreFailure},
};

use crate::scheduler::Scheduler;
use crate::{WorkerError, routing::resolve};

/// Worker bound to one profile history. Only the host can construct it.
/// It has no client grants and cannot submit new user commands.
/// The host owns the store and resolver. Dropping this borrowed worker
/// neither cancels committed work nor closes either resource.
pub struct Delivery<'a, S, R: ?Sized> {
    store: &'a S,
    history: History,
    drivers: &'a R,
    scheduler: &'a Scheduler,
}

impl<'a, S, R> Delivery<'a, S, R>
where
    S: DeliveryStore,
    R: DriverResolver<Driver: CreateDriver> + ?Sized,
{
    /// Bind delayed work to its original storage history and session registry.
    pub fn new(store: &'a S, history: History, drivers: &'a R, scheduler: &'a Scheduler) -> Self {
        Self {
            store,
            history,
            drivers,
            scheduler,
        }
    }

    /// Commit permission before issuing exactly one create. Never retry a call.
    /// A missing original adapter blocks dispatch without replacing its
    /// session, consuming a delivery number or discarding the output claim.
    pub fn dispatch(&self, task: TaskId) -> Result<CreateAttempt, WorkerError> {
        let facts = snapshot(self.store, self.history, task)?;
        if facts.recovery_required {
            return Err(WorkerError::RecoveryRequired);
        }
        let execution = facts.task.execution();
        let _permit = self.scheduler.dispatch(execution.session.instance)?;
        let driver = resolve(self.drivers, execution.session)?;
        let attempt = CreateAttempt {
            execution,
            number: facts.next.ok_or(StoreFailure::OutOfRange)?,
        };
        let plan = plan_dispatch(&facts.task, attempt, facts.claim)?;
        self.store.persist(self.history, plan, None)?;

        let evidence = driver.create(attempt, facts.task.download());
        if evidence.attempt() != attempt || evidence::requires_lease(evidence) {
            // Preserve the foreign reply even if scheduling the original
            // lookup fails. Attempt both writes if either store call fails.
            let isolated = self.store.isolate(self.history, evidence);
            self.record(CreateEvidence::OutcomeUnknown(attempt), None)?;
            isolated?;
            return Err(WorkerError::UnmatchedEvidence);
        }
        if let Err(error) = self.record(evidence, None) {
            // A failed result commit may leave an authorized call in flight.
            // If the store is usable, schedule read-only investigation now.
            // A committed result is idempotent. Otherwise startup recovers it.
            let _ = self.record(CreateEvidence::OutcomeUnknown(attempt), None);
            return Err(error);
        }
        Ok(attempt)
    }

    /// Read-only work due now. A cooling or already claimed lookup is skipped.
    pub fn pending(&self, task: TaskId) -> Result<Vec<CreateAttempt>, WorkerError> {
        let mut permit = self.scheduler.urgent(size_of::<TaskId>())?;
        let keys = self.store.pending(self.history, task)?;
        permit.include(&keys)?;
        Ok(keys)
    }

    /// Recheck early after a reconnect or a signal that the call has settled.
    /// This does not grant permission to create a new writer.
    pub fn resume_inventory(&self, attempt: CreateAttempt) -> Result<(), WorkerError> {
        let _permit = self.scheduler.urgent(size_of::<CreateAttempt>())?;
        Ok(self.store.resume(self.history, attempt)?)
    }
}

pub(crate) fn snapshot(
    store: &impl DeliveryStore,
    history: History,
    task: TaskId,
) -> Result<DeliverySnapshot, WorkerError> {
    store
        .delivery_snapshot(history, task)?
        .ok_or(PlanError::TaskNotFound.into())
}
