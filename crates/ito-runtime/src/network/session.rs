//! Hold a bounded scheduling slot, never a database transaction, during
//! a driver call. Only the winner of the issuance transaction can send.

use super::{Network, NetworkSnapshot, NetworkTarget};
use crate::{WorkerError, routing::resolve};
use ito_domain::{NetworkContext, NetworkSettings};
use ito_engine::{
    PlanError,
    network::{NetworkProgress, plan_session, progress},
};
use ito_ports::{
    network::{
        NetworkAction, NetworkDriver, NetworkInspection, NetworkPhase, NetworkReadback,
        NetworkSessionSnapshot, NetworkSessionStore, NetworkStatus, SessionPlan,
    },
    session::DriverResolver,
    store::StoreFailure,
};

const TURN_BYTES: usize = size_of::<SessionPlan>()
    + size_of::<NetworkStatus>()
    + size_of::<NetworkReadback>()
    + size_of::<NetworkAction>()
    + size_of::<NetworkSessionSnapshot>();

impl<S: NetworkSessionStore, R: DriverResolver<Driver: NetworkDriver> + ?Sized> Network<'_, S, R> {
    /// Drive one binding with freshly verified evidence. Calls never wait for
    /// an alert. Retry pending work with the same inputs for inspection only.
    /// A missing or uncertain commit never authorizes a send. On stale facts
    /// load current intent again. Preserve the claim if withdrawal is unproven.
    pub fn drive(
        &self,
        target: &NetworkTarget,
        context: NetworkContext,
    ) -> Result<NetworkProgress, WorkerError> {
        let binding = target.binding();
        let expected = &target.expected;
        let context = target.constrain(context);
        let session = binding.attempt.execution.session;
        let closed = expected.policy.evaluate(context).settings() == NetworkSettings::CLOSED;
        let mut permit = if closed {
            self.scheduler.urgent(TURN_BYTES)?
        } else {
            self.scheduler.ordinary(TURN_BYTES)?
        };
        let mut turn = permit.binding_turn(binding)?;
        let _admission = self.scheduler.begin_admission()?;
        let _call = turn.permit().driver_turn(session.instance)?;
        let current = self.session(expected, binding)?;
        if !target.matches(&current) {
            return Err(StoreFailure::StalePlan.into());
        }
        let NetworkSessionSnapshot { facts, status, .. } = current;
        let driver = resolve(self.drivers, session)?;
        if facts.recovery_required && !closed {
            return Err(WorkerError::RecoveryRequired);
        }
        let plan = plan_session(
            self.history,
            &expected.policy,
            &facts,
            binding,
            context,
            &status,
        )?;
        let sent = plan.is_some();
        let action = if let Some(plan) = plan {
            self.store.commit_session(&plan)?;
            let action = &plan.next().action;
            self.current(expected, action)
                .inspect_err(|_| driver.inhibit_network(binding))?;
            driver.apply_network(action);
            action.clone()
        } else {
            status.latest.ok_or(StoreFailure::StalePlan)?.action
        };

        self.inspect(expected, driver, &action, sent)
            .inspect_err(|_| {
                // A reentrant pause, removal or policy edit can invalidate a
                // just-applied setting. Local inhibition is never a receipt.
                driver.inhibit_network(binding);
            })
    }

    fn inspect(
        &self,
        expected: &NetworkSnapshot,
        driver: &R::Driver,
        action: &NetworkAction,
        sent: bool,
    ) -> Result<NetworkProgress, WorkerError> {
        self.current(expected, action)?;
        let reply = driver.inspect_network(action);
        let NetworkSessionSnapshot {
            facts, mut status, ..
        } = self.current(expected, action)?;
        let confirmed = status
            .latest
            .as_ref()
            .is_some_and(|row| row.phase == NetworkPhase::Confirmed);
        if confirmed
            && !matches!(&reply, NetworkInspection::Observed(value) if value.matches(action))
        {
            // Withhold expansion on other bindings too. A lost proof is
            // persisted before returning even a transient pending result.
            let plan = SessionPlan::invalidate(&facts, &status, action).map_err(PlanError::from)?;
            self.store.commit_session(&plan)?;
            status = self.current(expected, action)?.status;
        }
        let observed = match reply {
            NetworkInspection::Pending => None,
            NetworkInspection::Observed(value) => {
                if !value.matches(action) {
                    return Err(WorkerError::UnmatchedReply);
                }
                if !confirmed {
                    let plan = SessionPlan::confirm(
                        self.history,
                        &expected.policy,
                        &facts,
                        &status,
                        &value,
                    )
                    .map_err(PlanError::from)?;
                    self.store.commit_session(&plan)?;
                    status = self.current(expected, action)?.status;
                }
                Some(value)
            }
            NetworkInspection::Fenced(ref closed) => {
                if closed != action {
                    return Err(WorkerError::UnmatchedReply);
                }
                // The original call may have died before reaching the driver.
                // Only an irreversible fence can justify a new send. Bound
                // the turn to one send even if every request is rejected.
                if !sent {
                    let plan = SessionPlan::replace_fenced(&facts, &status, &reply)
                        .map_err(PlanError::from)?;
                    self.store.commit_session(&plan)?;
                    let fresh = &plan.next().action;
                    self.current(expected, fresh)?;
                    driver.apply_network(fresh);
                    self.current(expected, fresh)?;
                }
                return Ok(NetworkProgress::Pending(NetworkSettings::CLOSED));
            }
        };
        progress(action, &status, observed.as_ref()).ok_or(StoreFailure::StalePlan.into())
    }

    fn current(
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
}
