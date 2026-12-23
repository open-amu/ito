//! Hold a bounded scheduling slot, never a database transaction, during
//! a driver call. Only the winner of the issuance transaction can send.

mod inspection;

use super::{Network, NetworkSnapshot, NetworkTarget};
use crate::{WorkerError, routing::resolve};
use inspection::{Check, report};
use ito_domain::{NetworkCapabilities, NetworkContext, NetworkSettings};
use ito_engine::{
    PlanError,
    network::{NetworkProgress, plan_session},
};
use ito_ports::{
    network::{
        NetworkAction, NetworkDriver, NetworkInspection, NetworkPhase, NetworkReadback,
        NetworkSessionSnapshot, NetworkSessionStore, NetworkStage, NetworkStatus, SessionPlan,
    },
    session::DriverResolver,
    store::StoreFailure,
};

// A turn may send exactly once. Inspecting a prepared assignment may
// spend that send right only after verifying the group and driver again.
enum Turn {
    Issue,
    Inspect,
    VerifyPreparation,
}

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
    /// On Deferred, schedule a fresh prepare at the hold's retry interval
    /// or on the indicated owner change. A timer never grants a route.
    /// After a quota refusal wait for another binding to release its budget.
    pub fn drive(
        &self,
        target: &NetworkTarget,
        context: NetworkContext,
    ) -> Result<NetworkProgress, WorkerError> {
        let binding = target.binding();
        let expected = &target.expected;
        let mut context = target.constrain(context);
        let session = binding.attempt.execution.session;
        let driver = resolve(self.drivers, session)?;
        let ceiling = driver
            .network_capabilities()
            .ok_or(WorkerError::DriverNotBuilt(session))?;
        context.driver = context.driver.intersect(ceiling);
        let requested = expected.policy.evaluate(context).settings();
        context.driver = context.driver.intersect(driver.route_ceiling(requested));
        let closed = expected.policy.evaluate(context).settings() == NetworkSettings::CLOSED;
        let mut permit = if closed {
            self.scheduler.urgent(TURN_BYTES)?
        } else {
            self.scheduler.ordinary(TURN_BYTES)?
        };
        let mut turn = permit.binding_turn(binding)?;
        let _admission = self.scheduler.begin_admission()?;
        let _call = turn.permit().driver_turn(session.instance)?;
        // Withdraw unconditionally. Sample local holds only for possible grants.
        let accepted = !closed && driver.accepts_network_source(context.privacy);
        let hold = accepted.then(|| driver.network_hold(binding)).flatten();
        if !closed && (!accepted || hold.is_some()) {
            context.probe = NetworkCapabilities::NONE;
        }
        let current = self.session(expected, binding)?;
        if !target.matches(&current) {
            return Err(StoreFailure::StalePlan.into());
        }
        let NetworkSessionSnapshot { facts, status, .. } = current;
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
        let (action, turn) = match plan {
            Some(plan) => {
                self.store.commit_session(&plan)?;
                (plan.next().action.clone(), Turn::Issue)
            }
            None => {
                let action = &status
                    .latest
                    .as_ref()
                    .ok_or(StoreFailure::StalePlan)?
                    .action;
                let turn = if status.covers(action) && action.needs_activation() {
                    Turn::VerifyPreparation
                } else {
                    Turn::Inspect
                };
                (action.clone(), turn)
            }
        };
        let progress = self
            .reconcile(expected, driver, &action, turn)
            .inspect_err(|_| {
                // Local inhibition is never a receipt. Reentrant edits or
                // mismatched observations cannot leave a physical route open.
                driver.inhibit_network(binding);
            })?
            .ok_or(StoreFailure::QuotaExceeded)?;
        // Scheduling advice cannot replace a missing proof of withdrawal.
        if let Some(reason) = hold
            && matches!(
                progress,
                NetworkProgress::Ready(NetworkSettings::CLOSED)
                    | NetworkProgress::Restricted(NetworkSettings::CLOSED)
            )
        {
            return Ok(NetworkProgress::Deferred(reason));
        }
        Ok(progress)
    }

    // None denotes an activation declined for lack of capacity. No send
    // right was issued, so the verified preparation remains in force.
    fn reconcile(
        &self,
        expected: &NetworkSnapshot,
        driver: &R::Driver,
        action: &NetworkAction,
        turn: Turn,
    ) -> Result<Option<NetworkProgress>, WorkerError> {
        if matches!(turn, Turn::Issue) {
            self.send(expected, driver, action)?;
        }
        let (snapshot, reply) = self.inspect(expected, driver, action, Check::Existing)?;
        let NetworkSessionSnapshot { facts, status, .. } = snapshot;
        let plan = match (&reply, turn) {
            (NetworkInspection::Observed(value), Turn::VerifyPreparation)
                if status.covers(action) =>
            {
                SessionPlan::activate(&facts, &status, value)
            }
            (NetworkInspection::Fenced(_), Turn::VerifyPreparation | Turn::Inspect) => {
                SessionPlan::replace_fenced(&facts, &status, &reply)
            }
            (
                NetworkInspection::Pending
                | NetworkInspection::Inconsistent
                | NetworkInspection::Observed(_)
                | NetworkInspection::Fenced(_),
                Turn::Issue | Turn::Inspect | Turn::VerifyPreparation,
            ) => {
                return report(action, &status, &reply).map(Some);
            }
        }
        .map_err(PlanError::from)?;
        let fresh = &plan.next().action;
        match self.store.commit_session(&plan) {
            Err(StoreFailure::QuotaExceeded)
                if matches!(fresh.stage, NetworkStage::Activate(_)) =>
            {
                return Ok(None);
            }
            result => result?,
        }
        self.send(expected, driver, fresh)?;
        if matches!(reply, NetworkInspection::Fenced(_)) {
            self.current(expected, fresh)?;
            return Ok(Some(NetworkProgress::Pending(NetworkSettings::CLOSED)));
        }
        let (snapshot, reply) = self.inspect(expected, driver, fresh, Check::Activating)?;
        report(fresh, &snapshot.status, &reply).map(Some)
    }

    fn send(
        &self,
        expected: &NetworkSnapshot,
        driver: &R::Driver,
        action: &NetworkAction,
    ) -> Result<(), WorkerError> {
        let snapshot = self.current(expected, action)?;
        // Invalidation preserves the action for inspection. The sequence
        // alone cannot prove the sender still owns the pending assignment.
        if snapshot.status.latest.as_ref().map(|row| row.phase) != Some(NetworkPhase::Pending) {
            return Err(StoreFailure::StalePlan.into());
        }
        self.check_activation(&snapshot, action)?;
        driver.apply_network(action);
        Ok(())
    }
}
