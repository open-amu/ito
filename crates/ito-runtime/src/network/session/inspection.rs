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
        NetworkAction, NetworkDriver, NetworkInspection, NetworkPhase, NetworkSessionSnapshot,
        NetworkSessionStore, NetworkStage, NetworkStatus, SessionPlan,
    },
    session::DriverResolver,
    store::StoreFailure,
};

pub(super) enum Check {
    Existing,
    Activating,
}

impl<S: NetworkSessionStore, R: DriverResolver<Driver: NetworkDriver> + ?Sized> Network<'_, S, R> {
    // Issuance makes the local binding pending. Only its own missing
    // reply may be ignored. Once published, a subsequent activation may
    // legitimately make another binding pending again.
    pub(super) fn check_activation(
        &self,
        snapshot: &NetworkSessionSnapshot,
        action: &NetworkAction,
    ) -> Result<(), WorkerError> {
        let status = &snapshot.status;
        if matches!(action.stage, NetworkStage::Activate(_))
            && !status.peers_confirmed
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
