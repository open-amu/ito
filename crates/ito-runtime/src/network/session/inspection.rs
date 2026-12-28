//! A new inspection may invalidate a previously published result. Persist
//! the withdrawal before returning even a transient pending observation.

use super::{Network, NetworkSnapshot};
use crate::WorkerError;
use ito_engine::{
    PlanError,
    network::{NetworkProgress, progress},
};
use ito_ports::{
    network::{
        NetworkAction, NetworkConnections, NetworkDriver, NetworkInspection, NetworkPhase,
        NetworkSessionSnapshot, NetworkSessionStore, NetworkStage, NetworkStatus, OtherBindings,
        SessionPlan,
    },
    session::DriverResolver,
    store::StoreFailure,
};

pub(super) enum Check {
    Existing,
    Activating,
}

impl<S: NetworkSessionStore, R: DriverResolver<Driver: NetworkDriver> + ?Sized> Network<'_, S, R> {
    pub(super) fn current(
        &self,
        expected: &NetworkSnapshot,
        action: &NetworkAction,
    ) -> Result<NetworkSessionSnapshot, WorkerError> {
        let current = self.session(expected, action.binding)?;
        if !action.permitted(&current.facts)
            || current.status.latest.as_ref().map(|row| &row.action) != Some(action)
        {
            return Err(StoreFailure::StalePlan.into());
        }
        Ok(current)
    }

    // The transaction already checked every participant. Ordinary changes
    // delay publication and future grants. Only an explicit loss of proof
    // can interrupt this activation before it crosses the publication mark.
    pub(super) fn check_activation(
        &self,
        snapshot: &NetworkSessionSnapshot,
        action: &NetworkAction,
    ) -> Result<(), WorkerError> {
        let status = &snapshot.status;
        if matches!(action.stage, NetworkStage::Activate(_))
            && status.other_bindings == OtherBindings::Unverified
            && status.published < Some(action.sequence)
        {
            let record = status.latest.as_ref().ok_or(StoreFailure::StalePlan)?;
            if record.has_proof() {
                let revoke = SessionPlan::invalidate(&snapshot.facts, status, action)
                    .map_err(PlanError::from)?;
                self.store.commit_session(&revoke)?;
            }
            return Err(StoreFailure::StalePlan.into());
        }
        Ok(())
    }

    pub(super) fn inspect(
        &self,
        expected: &NetworkSnapshot,
        driver: &R::Driver,
        action: &NetworkAction,
        check: Check,
    ) -> Result<(NetworkSessionSnapshot, NetworkInspection), WorkerError> {
        let current = || {
            let snapshot = self.current(expected, action)?;
            if matches!(check, Check::Activating) {
                self.check_activation(&snapshot, action)?;
            }
            Ok::<_, WorkerError>(snapshot)
        };
        current()?;
        let reply = driver.inspect_network(action);
        let mut snapshot = current()?;
        let facts = &snapshot.facts;
        let status = &snapshot.status;
        let record = status.latest.as_ref().ok_or(StoreFailure::StalePlan)?;
        let plan = if record.loses_proof(&reply) {
            Some(SessionPlan::invalidate(facts, status, action))
        } else if let NetworkInspection::Observed(value) = &reply {
            (value.matches(action) && record.phase != NetworkPhase::Confirmed)
                .then(|| SessionPlan::confirm(self.history, &expected.policy, facts, status, value))
        } else {
            None
        };
        if let Some(plan) = plan {
            self.store.commit_session(&plan.map_err(PlanError::from)?)?;
            snapshot = current()?;
        }
        match &reply {
            NetworkInspection::Inconsistent => Err(WorkerError::UnmatchedReply),
            NetworkInspection::Observed(value) if !value.matches(action) => {
                Err(WorkerError::UnmatchedReply)
            }
            NetworkInspection::Fenced(closed) if closed != action => {
                Err(WorkerError::UnmatchedReply)
            }
            NetworkInspection::Pending
            | NetworkInspection::Observed(_)
            | NetworkInspection::Fenced(_) => Ok((snapshot, reply)),
        }
    }

    pub(in crate::network) fn verify_route(
        &self,
        expected: &NetworkSnapshot,
        driver: &R::Driver,
        action: &NetworkAction,
    ) -> Result<NetworkConnections, WorkerError> {
        // This binding turn still belongs to the observed sequence. Close
        // locally even if recording the loss of proof failed. An unrelated
        // membership change alone only delays candidate ingestion.
        let (snapshot, reply) = self
            .inspect(expected, driver, action, Check::Existing)
            .inspect_err(|_| driver.inhibit_network(action.binding))?;
        let NetworkInspection::Observed(observed) = reply else {
            driver.inhibit_network(action.binding);
            return Err(StoreFailure::StalePlan.into());
        };
        if !snapshot.status.covers(action) {
            return Err(StoreFailure::StalePlan.into());
        }
        Ok(observed.connections)
    }
}

pub(super) fn report(
    action: &NetworkAction,
    status: &NetworkStatus,
    reply: &NetworkInspection,
) -> Result<NetworkProgress, WorkerError> {
    let observed = match reply {
        NetworkInspection::Pending | NetworkInspection::Fenced(_) => None,
        NetworkInspection::Inconsistent => return Err(WorkerError::UnmatchedReply),
        NetworkInspection::Observed(value) => Some(value),
    };
    progress(action, status, observed).ok_or(StoreFailure::StalePlan.into())
}
