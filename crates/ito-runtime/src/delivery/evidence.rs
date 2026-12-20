//! Commit driver evidence against the latest intent. Only replanning is
//! retryable. Never repeat the call or reuse a stale inventory ticket.

use ito_domain::{CreateAttempt, TransitionError};
use ito_engine::{PlanError, reconcile_create};
use ito_ports::{
    delivery::{CreateDriver, CreateEvidence, DeliveryStore, InventoryRetry},
    session::DriverResolver,
    store::StoreFailure,
};

use super::{Delivery, WorkerError};
use crate::routing::resolve;

// A proof of absence is only meaningful with the ticket for that lookup.
pub(super) fn requires_inventory_ticket(evidence: CreateEvidence) -> bool {
    match evidence {
        CreateEvidence::NotApplied(_) => true,
        CreateEvidence::Bound(_)
        | CreateEvidence::Rejected(_)
        | CreateEvidence::OutcomeUnknown(_) => false,
    }
}

// A verified writer still needs attention after a ticket or output claim is lost.
fn identifies_writer(evidence: CreateEvidence) -> bool {
    match evidence {
        CreateEvidence::Bound(_) => true,
        CreateEvidence::NotApplied(_)
        | CreateEvidence::Rejected(_)
        | CreateEvidence::OutcomeUnknown(_) => false,
    }
}

impl<S, R> Delivery<'_, S, R>
where
    S: DeliveryStore,
    R: DriverResolver<Driver: CreateDriver> + ?Sized,
{
    fn unmatched<T>(&self, evidence: CreateEvidence) -> Result<T, WorkerError> {
        self.store.isolate(self.history, evidence)?;
        Err(WorkerError::UnmatchedEvidence)
    }

    /// Correlate a verified live or late notification. Negative inventory
    /// results require a ticket from the corresponding lookup.
    pub fn observe(&self, evidence: CreateEvidence) -> Result<bool, WorkerError> {
        let _permit = self.scheduler.urgent(size_of::<CreateEvidence>())?;
        if requires_inventory_ticket(evidence) {
            return self.unmatched(evidence);
        }
        self.record(evidence, None)
    }

    /// Investigate one due delivery. An incomplete lookup remains pending
    /// after a short backoff. A completed but inconclusive lookup is suspended.
    /// An overlapping command invalidates the ticket, so stale absence cannot
    /// authorize another create.
    pub fn inventory(&self, attempt: CreateAttempt) -> Result<bool, WorkerError> {
        let _permit = self
            .scheduler
            .inventory(attempt.execution.session.instance)?;
        let driver = resolve(self.drivers, attempt.execution.session)?;
        let Some(ticket) = self.store.claim_inventory(self.history, attempt)? else {
            return Ok(false);
        };
        let answer = driver.inventory(attempt);
        let result = match answer {
            Ok(evidence) if evidence.attempt() == attempt => self.record(evidence, Some(ticket)),
            Ok(evidence) => self.unmatched(evidence),
            Err(InventoryRetry::InFlight | InventoryRetry::Unavailable) => {
                self.store.defer(ticket).map(|()| false).map_err(Into::into)
            }
        };
        let Err(error) = result else {
            return result;
        };
        // Loss of a ticket invalidates negative proof, but a verified
        // writer can still be correlated as a late binding.
        if error == WorkerError::Storage(StoreFailure::StalePlan)
            && let Ok(evidence) = answer
            && identifies_writer(evidence)
        {
            return self.record(evidence, None);
        }
        // A foreign answer is not a completed lookup of this delivery.
        // If deferral fails, still try to give back the original ticket.
        let failure = if error == WorkerError::UnmatchedEvidence {
            match self.store.defer(ticket) {
                Ok(()) | Err(StoreFailure::StalePlan) => return Err(error),
                Err(other) => other.into(),
            }
        } else {
            error
        };
        // A conditional return cannot cancel a newer ticket or reopen a
        // successful commit whose reply was lost.
        match self.store.relinquish(ticket) {
            Ok(()) | Err(StoreFailure::StalePlan) => Err(failure),
            Err(other) => Err(other.into()),
        }
    }

    pub(super) fn record(
        &self,
        evidence: CreateEvidence,
        ticket: Option<S::Ticket>,
    ) -> Result<bool, WorkerError> {
        const MAX_PLANS: usize = 8;
        let task = evidence.attempt().execution.task;
        for _ in 0..MAX_PLANS {
            let Some(snapshot) = self.store.delivery_snapshot(self.history, task)? else {
                return self.unmatched(evidence);
            };
            let plan = match reconcile_create(&snapshot.task, evidence) {
                Ok(None) => {
                    if let Some(ticket) = ticket {
                        self.store.suspend(ticket)?;
                    }
                    return Ok(false);
                }
                Ok(Some(plan)) if !snapshot.task.is_released() || identifies_writer(evidence) => {
                    plan
                }
                Ok(Some(_))
                | Err(PlanError::Transition(
                    TransitionError::StaleExecution | TransitionError::UnexpectedAttempt,
                )) => return self.unmatched(evidence),
                Err(error) => return Err(error.into()),
            };
            match self.store.persist(self.history, plan, ticket) {
                Ok(()) => return Ok(true),
                Err(StoreFailure::StalePlan) if ticket.is_none() => continue,
                Err(StoreFailure::UnmatchedEvidence) => return self.unmatched(evidence),
                Err(error) => return Err(error.into()),
            }
        }
        Err(StoreFailure::StalePlan.into())
    }
}
