//! Reconcile an ambiguous policy write before any thread can continue to
//! rely on an old authorization. Network confirmation lasts for this open.

#[cfg(test)]
mod tests;

use super::ManagedProfile;
use crate::{NetworkConditions, NetworkSettings, ProfileError, Shared, shared::NetworkShares};
use ito_ports::{store::StoreFailure, watch::WatchStore};
use ito_runtime::{Network, NetworkSnapshot};
use std::{
    sync::{MutexGuard, TryLockError},
    time::{Duration, Instant},
};

impl ManagedProfile {
    /// Explicitly confirm the host's current network conditions. Concurrent
    /// callers wait their turn and each replaces the preceding policy.
    /// A queued caller is refused once shutdown starts. A stale policy needs
    /// a fresh call. A gate opens only after physical readback.
    /// Pass profile totals. This open redistributes them as eligible
    /// sessions change, issuing a new policy version if the divisor changes.
    /// The returned snapshot can therefore become stale without another call.
    pub fn configure_network(
        &self,
        settings: NetworkSettings,
        conditions: NetworkConditions,
    ) -> Result<NetworkSnapshot, ProfileError> {
        self.shared
            .call(|| self.shared.confirm_network(settings, conditions))
    }
}

impl Shared {
    pub(crate) fn configuring(&self) -> Result<MutexGuard<'_, NetworkShares>, ProfileError> {
        self.configuration.try_lock().map_err(|cause| match cause {
            TryLockError::WouldBlock => StoreFailure::Busy.into(),
            TryLockError::Poisoned(_) => ProfileError::Thread,
        })
    }

    fn confirm_network(
        &self,
        settings: NetworkSettings,
        conditions: NetworkConditions,
    ) -> Result<NetworkSnapshot, ProfileError> {
        let mut members = self.configuring()?;
        self.check_admission()?;
        let network = Network::new(&*self.store, self.store.history(), &self.scheduler);
        let before = network.policy()?;
        self.publish_network(&mut members, &before, settings, conditions)
    }

    // Only this open's explicit confirmation can start a redistribution.
    // Keep the same serialization through publication so a concurrent
    // restriction cannot be overwritten by a stale relaxation.
    pub(crate) fn redistribute(&self, now: Instant) -> Result<Duration, ProfileError> {
        let idle = Duration::from_secs(1);
        let mut members = self.configuring()?;
        let Some(wait) = members.wait(now) else {
            return Ok(idle);
        };
        if !wait.is_zero() {
            return Ok(wait);
        }
        self.check_admission()?;
        let policy = self
            .network
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .clone();
        if let Some(before) = policy {
            let current = before.policy();
            if current.budget_shares() != members.divisor(current.settings()) {
                self.publish_network(
                    &mut members,
                    &before,
                    current.settings(),
                    current.conditions(),
                )?;
                return Ok(idle);
            }
        }
        members.published();
        Ok(idle)
    }

    fn publish_network(
        &self,
        members: &mut NetworkShares,
        before: &NetworkSnapshot,
        settings: NetworkSettings,
        conditions: NetworkConditions,
    ) -> Result<NetworkSnapshot, ProfileError> {
        let network = Network::new(&*self.store, self.store.history(), &self.scheduler);
        let divisor = members.divisor(settings);
        let next = match network.configure_shared(before, settings, conditions, divisor) {
            Ok(next) => next,
            Err(ito_runtime::WorkerError::Storage(
                cause @ (StoreFailure::StalePlan | StoreFailure::OutcomeUnknown),
            )) => {
                // Include the version and the normalized divisor. A later
                // policy with equal host inputs cannot settle this commit.
                let expected = before
                    .policy()
                    .configure_shared(settings, conditions, divisor);
                let observed = network.policy();
                match (expected, observed) {
                    (Ok(plan), Ok(current))
                        if current.policy() == plan.as_ref().unwrap_or(before.policy()) =>
                    {
                        current
                    }
                    _ => {
                        self.fail(cause.into());
                        return Err(cause.into());
                    }
                }
            }
            Err(error) => return Err(error.into()),
        };
        *self.network.lock().map_err(|_| ProfileError::Thread)? = Some(next.clone());
        members.published();
        self.store.wake();
        Ok(next)
    }
}
