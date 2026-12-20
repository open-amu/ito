//! Commit driver evidence against the latest intent. Only replanning is
//! retryable. Never repeat the call or reuse a stale inventory lease.

use ito_domain::{CreateAttempt, TransitionError};
use ito_engine::{PlanError, reconcile_create};
use ito_ports::{
    delivery::DeliveryStore,
    driver::{CreateDriver, CreateEvidence},
    store::StoreFailure,
};

use super::{DeliveryError, Dispatcher};

impl<S: DeliveryStore> Dispatcher<S> {
    pub(super) fn unmatched<T>(&self, evidence: CreateEvidence) -> Result<T, DeliveryError> {
        self.store.isolate(self.history, evidence)?;
        Err(DeliveryError::UnmatchedEvidence)
    }

    /// Correlate a verified live or late notification. Negative inventory
    /// results must use a lease, never an unsolicited notification.
    pub fn observe(&self, evidence: CreateEvidence) -> Result<bool, DeliveryError> {
        if matches!(evidence, CreateEvidence::NotApplied(_)) {
            return self.unmatched(evidence);
        }
        self.record(evidence, None)
    }

    /// Investigate one pending delivery. No progress suspends this exact
    /// lookup. An overlapping command invalidates the lease and schedules
    /// a fresh lookup, so stale absence cannot authorize a retry.
    pub fn inventory(
        &self,
        attempt: CreateAttempt,
        driver: &dyn CreateDriver,
    ) -> Result<bool, DeliveryError> {
        if driver.session() != attempt.execution.session {
            return Err(DeliveryError::DriverNotBuilt(attempt.execution.session));
        }
        let Some(ticket) = self.store.lease(self.history, attempt)? else {
            return Ok(false);
        };
        let evidence = driver.inventory(attempt);
        let result = if evidence.attempt() == attempt {
            self.record(evidence, Some(ticket))
        } else {
            self.unmatched(evidence)
        };
        match result {
            Err(DeliveryError::UnmatchedEvidence) => {
                match self.store.suspend(ticket) {
                    Ok(()) | Err(StoreFailure::StalePlan) => {}
                    Err(error) => return Err(error.into()),
                }
                result
            }
            // Loss of the lease invalidates negative proof. A verified
            // writer is still real and can be correlated as a late binding.
            Err(DeliveryError::Storage(StoreFailure::StalePlan))
                if matches!(evidence, CreateEvidence::Bound(_)) =>
            {
                self.observe(evidence)
            }
            Err(_) => {
                // Even if the commit reply was lost, a conditional return
                // cannot cancel a newer lease or reopen completed work.
                match self.store.relinquish(ticket) {
                    Ok(()) | Err(StoreFailure::StalePlan) => result,
                    Err(other) => Err(other.into()),
                }
            }
            Ok(_) => result,
        }
    }

    fn record(
        &self,
        evidence: CreateEvidence,
        ticket: Option<S::Ticket>,
    ) -> Result<bool, DeliveryError> {
        const MAX_PLANS: usize = 8;
        let id = evidence.attempt().execution.task;
        for _ in 0..MAX_PLANS {
            let Some(snapshot) = self.store.delivery(self.history, id)? else {
                return self.unmatched(evidence);
            };
            let plan = match reconcile_create(&snapshot.task, evidence) {
                Ok(None) => {
                    if let Some(ticket) = ticket {
                        self.store.suspend(ticket)?;
                    }
                    return Ok(false);
                }
                Ok(Some(plan))
                    if !snapshot.task.is_released()
                        || matches!(evidence, CreateEvidence::Bound(_)) =>
                {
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
