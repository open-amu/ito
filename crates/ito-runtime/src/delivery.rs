//! One delivery step at a time. A driver call is never inside a transaction.
//! A failed or ambiguous commit cannot grant permission to call the driver.

mod evidence;

use std::sync::Arc;

use ito_domain::{CreateAttempt, TaskId};
use ito_engine::{PlanError, plan_dispatch};
use ito_ports::{
    delivery::{CreateDriver, CreateEvidence, DeliverySnapshot, DeliveryStore},
    session::DriverResolver,
    store::{History, StoreFailure},
};

use crate::{WorkerError, routing::resolve};

/// Worker bound to one profile history. Only the host can construct it.
/// It has no client grants and cannot submit new user commands.
pub struct Delivery<S> {
    store: Arc<S>,
    history: History,
}

impl<S: DeliveryStore> Delivery<S> {
    /// Bind even delayed work to the epoch that scheduled it.
    pub fn new(store: Arc<S>, history: History) -> Self {
        Self { store, history }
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

impl<S: DeliveryStore> Delivery<S> {
    /// Commit permission before issuing exactly one create. Never retry a call.
    /// A missing original adapter blocks dispatch without replacing its
    /// session, consuming a delivery number or discarding the output claim.
    pub fn dispatch(
        &self,
        task: TaskId,
        drivers: &(impl DriverResolver<Driver: CreateDriver> + ?Sized),
    ) -> Result<CreateAttempt, WorkerError> {
        let facts = snapshot(self.store.as_ref(), self.history, task)?;
        if facts.recovery_required {
            return Err(WorkerError::RecoveryRequired);
        }
        let execution = facts.task.execution();
        let driver = resolve(drivers, execution.session)?;
        let attempt = CreateAttempt {
            execution,
            number: facts.next.ok_or(StoreFailure::OutOfRange)?,
        };
        let plan = plan_dispatch(&facts.task, attempt, facts.claim)?;
        self.store.persist(self.history, plan, None)?;

        let evidence = driver.create(attempt, facts.task.download());
        if evidence.attempt() != attempt || matches!(evidence, CreateEvidence::NotApplied(_)) {
            // Preserve the foreign reply even if scheduling the original
            // lookup fails. Attempt both writes if either store call fails.
            let isolated = self.store.isolate(self.history, evidence);
            self.observe(CreateEvidence::OutcomeUnknown(attempt))?;
            isolated?;
            return Err(WorkerError::UnmatchedEvidence);
        }
        if let Err(error) = self.observe(evidence) {
            // A failed result commit may leave an authorized call in flight.
            // If the store is usable, schedule read-only investigation now.
            // A committed result is idempotent. Otherwise startup recovers it.
            let _ = self.observe(CreateEvidence::OutcomeUnknown(attempt));
            return Err(error);
        }
        Ok(attempt)
    }

    /// Read-only work due now. A cooling or already claimed lookup is skipped.
    pub fn pending(&self, task: TaskId) -> Result<Vec<CreateAttempt>, WorkerError> {
        Ok(self.store.pending(self.history, task)?)
    }

    /// Recheck early after a reconnect or a signal that the call has settled.
    /// This does not grant permission to create a new writer.
    pub fn resume_inventory(&self, attempt: CreateAttempt) -> Result<(), WorkerError> {
        Ok(self.store.resume(self.history, attempt)?)
    }
}
