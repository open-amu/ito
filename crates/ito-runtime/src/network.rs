//! Read and replace host intent without borrowing user authority. A caller
//! must resolve an ambiguous commit by loading the profile again.

mod discovery;
pub use discovery::{AnnounceProgress, TrackerSlot, TrackerTarget};
mod session;
mod target;
pub use target::NetworkTarget;

#[cfg(test)]
mod tests;

use crate::{WorkerError, delivery::snapshot, scheduler::Scheduler};
use ito_domain::{Binding, NetworkConditions, NetworkContext, NetworkPolicy, NetworkSettings};
use ito_engine::network::{NetworkAssessment, assess, plan_configure_shared};
use ito_ports::{
    delivery::{DeliverySnapshot, DeliveryStore},
    network::{NetworkPlan, NetworkStore},
    store::{History, StoreFailure},
};

/// Exact predecessor for the next edit. Keep the snapshot with its history.
/// It describes configuration only and never permits a network operation.
///
/// ```
/// use ito_runtime::NetworkSnapshot;
/// fn read(snapshot: &NetworkSnapshot) { let _ = snapshot.policy(); }
/// ```
/// ```compile_fail
/// use ito_runtime::NetworkSnapshot;
/// fn read(snapshot: &NetworkSnapshot) { let _ = snapshot.policy(); }
/// fn retarget(snapshot: &mut NetworkSnapshot, history: ito_ports::store::History) {
///     snapshot.history = history;
/// }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkSnapshot {
    history: History,
    policy: NetworkPolicy,
}

impl NetworkSnapshot {
    /// Storage lifetime in which this snapshot was read.
    pub fn history(&self) -> History {
        self.history
    }

    /// Persisted intent. Physical settings must be observed separately.
    pub fn policy(&self) -> &NetworkPolicy {
        &self.policy
    }
}

/// Borrow one open profile and its scheduler. No background work or driver
/// handles are owned here. Each call returns its permit on exit, including
/// on conflicts. Dropping the worker does not change a committed policy.
pub struct Network<'a, S: ?Sized, R: ?Sized = ()> {
    store: &'a S,
    history: History,
    scheduler: &'a Scheduler,
    drivers: &'a R,
}

impl<'a, S: NetworkStore + ?Sized> Network<'a, S> {
    /// Use the host's storage history and shared profile budget.
    pub fn new(store: &'a S, history: History, scheduler: &'a Scheduler) -> Self {
        Self {
            store,
            history,
            scheduler,
            drivers: &(),
        }
    }

    /// Bind a resolver borrowed from the host. A policy-only worker has
    /// no route to a driver. No lookup or registration happens here.
    pub fn with_drivers<'r, R: ito_ports::session::DriverResolver + ?Sized>(
        &self,
        drivers: &'r R,
    ) -> Network<'r, S, R>
    where
        'a: 'r,
    {
        Network {
            store: self.store,
            history: self.history,
            scheduler: self.scheduler,
            drivers,
        }
    }
}

impl<S: NetworkStore + ?Sized, R: ?Sized> Network<'_, S, R> {
    /// Read desired policy even while the recovery barrier is closed.
    pub fn policy(&self) -> Result<NetworkSnapshot, WorkerError> {
        let _permit = self.scheduler.urgent(size_of::<NetworkSnapshot>())?;
        Ok(NetworkSnapshot {
            history: self.history,
            policy: self.store.network_policy(self.history)?,
        })
    }

    /// Commit an absolute replacement. Even a no-op must match the live
    /// predecessor. On conflict or unknown outcome, load a new snapshot
    /// and reconcile host intent. Never blindly replay a stale relaxation.
    /// This operation never waits for or contacts a session.
    pub fn configure(
        &self,
        expected: &NetworkSnapshot,
        settings: NetworkSettings,
        conditions: NetworkConditions,
    ) -> Result<NetworkSnapshot, WorkerError> {
        self.configure_shared(expected, settings, conditions, std::num::NonZeroU8::MIN)
    }

    /// Commit the profile limits and divide them across a fixed number of
    /// shares. Every active session still needs an aggregate budget check.
    /// Changing the divisor invalidates the previous snapshot.
    pub fn configure_shared(
        &self,
        expected: &NetworkSnapshot,
        settings: NetworkSettings,
        conditions: NetworkConditions,
        budget_shares: std::num::NonZeroU8,
    ) -> Result<NetworkSnapshot, WorkerError> {
        if self.history != expected.history {
            return Err(StoreFailure::WrongEpoch.into());
        }
        let plan = plan_configure_shared(
            self.history,
            &expected.policy,
            settings,
            conditions,
            budget_shares,
        )?;
        let bytes = size_of::<NetworkPlan>() + size_of::<NetworkSnapshot>();
        let _permit = if plan.as_ref().is_some_and(NetworkPlan::withdraws_network) {
            self.scheduler.urgent(bytes)?
        } else {
            self.scheduler.ordinary(bytes)?
        };
        let _admission = self.scheduler.begin_admission()?;
        self.check(expected)?;
        let Some(plan) = plan else {
            return Ok(expected.clone());
        };
        self.store.commit_network(&plan)?;
        Ok(NetworkSnapshot {
            history: self.history,
            policy: plan.next().clone(),
        })
    }

    fn check(&self, expected: &NetworkSnapshot) -> Result<(), WorkerError> {
        if self.history != expected.history {
            return Err(StoreFailure::WrongEpoch.into());
        }
        if self.store.network_policy(self.history)? != expected.policy {
            return Err(StoreFailure::StalePlan.into());
        }
        Ok(())
    }
}

impl<S: NetworkStore + DeliveryStore, R: ?Sized> Network<'_, S, R> {
    /// Evaluate a writer against the current policy. Bracket the task
    /// snapshot with policy checks so a concurrent restriction cannot be
    /// attributed to the previous version. The restore barrier alone cannot
    /// attest to a fresh live session or new probes. No session is activated.
    pub fn assess(
        &self,
        expected: &NetworkSnapshot,
        binding: Binding,
        context: NetworkContext,
    ) -> Result<NetworkAssessment, WorkerError> {
        let _permit = self.scheduler.ordinary(
            size_of::<NetworkAssessment>()
                + size_of::<DeliverySnapshot>()
                + size_of::<NetworkSnapshot>(),
        )?;
        self.check(expected)?;
        let facts = snapshot(self.store, self.history, binding.attempt.execution.task)?;
        if facts.recovery_required || !self.store.network_ready(self.history)? {
            return Err(WorkerError::RecoveryRequired);
        }
        let decision = assess(self.history, &expected.policy, &facts, binding, context)?;
        self.check(expected)?;
        Ok(decision)
    }
}
