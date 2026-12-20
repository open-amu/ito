//! One delivery step at a time. A driver call is never inside a transaction.
//! A failed or ambiguous commit cannot grant permission to call the driver.

mod error;
mod evidence;

use std::sync::Arc;

use ito_domain::{CreateAttempt, TaskId, TransitionError};
use ito_engine::{PlanError, plan_dispatch};
use ito_ports::{
    delivery::{DeliverySnapshot, DeliveryStore},
    driver::{CreateDriver, CreateEvidence},
    service::History,
    store::{CommitPlan, StoreFailure},
};

pub use error::DeliveryError;

/// Worker bound to one profile history. Only the host can construct it.
/// It has no client grants and cannot submit new user commands.
pub struct Dispatcher<S> {
    pub(crate) store: Arc<S>,
    pub(crate) history: History,
}

impl<S> Dispatcher<S> {
    /// Bind even delayed work to the epoch that scheduled it.
    pub fn new(store: Arc<S>, history: History) -> Self {
        Self { store, history }
    }
}

impl<S: DeliveryStore> Dispatcher<S> {
    pub(crate) fn snapshot(&self, task: TaskId) -> Result<DeliverySnapshot, DeliveryError> {
        self.store
            .delivery(self.history, task)?
            .ok_or(PlanError::TaskNotFound.into())
    }

    /// Dispatch with the host's selected driver. No automatic retry of a call.
    pub fn dispatch(
        &self,
        task: TaskId,
        driver: &dyn CreateDriver,
    ) -> Result<CreateAttempt, DeliveryError> {
        self.dispatch_available(task, Some(driver))
    }

    /// A missing original adapter blocks dispatch without replacing its
    /// session, consuming a delivery number or discarding the output claim.
    pub fn dispatch_available(
        &self,
        task: TaskId,
        driver: Option<&dyn CreateDriver>,
    ) -> Result<CreateAttempt, DeliveryError> {
        let facts = self.snapshot(task)?;
        if facts.recovery_required {
            return Err(DeliveryError::RecoveryRequired);
        }
        let execution = facts.task.execution();
        let driver = driver
            .filter(|d| d.session() == execution.session)
            .ok_or(DeliveryError::DriverNotBuilt(execution.session))?;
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
            return Err(DeliveryError::UnmatchedEvidence);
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
    pub fn pending(&self, task: TaskId) -> Result<Vec<CreateAttempt>, DeliveryError> {
        Ok(self.store.pending(self.history, task)?)
    }

    /// Recheck early after a reconnect or a signal that the call has settled.
    /// This does not grant permission to create a new writer.
    pub fn resume_inventory(&self, attempt: CreateAttempt) -> Result<(), DeliveryError> {
        Ok(self.store.resume(self.history, attempt)?)
    }

    /// Conditionally release the synthetic claim. Retain the tombstone,
    /// all receipts, and all user files. False means no new release.
    pub fn release(&self, task: TaskId) -> Result<bool, DeliveryError> {
        let current = self.snapshot(task)?;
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
