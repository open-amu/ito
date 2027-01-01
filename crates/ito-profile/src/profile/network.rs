//! Reconcile an ambiguous policy write before any thread can continue to
//! rely on an old authorization. Network confirmation lasts for this open.

#[cfg(test)]
mod tests;

use super::ManagedProfile;
use crate::{
    NetworkCapabilities, NetworkCapability, NetworkConditions, NetworkSettings, ProfileError,
    Shared, shared::NetworkShares,
};
use ito_ports::{store::StoreFailure, watch::WatchStore};
use ito_runtime::{Network, NetworkSnapshot};
use std::{
    sync::{MutexGuard, TryLockError},
    time::{Duration, Instant},
};

#[cfg_attr(feature = "bindings", uniffi::export)]
impl ManagedProfile {
    /// Read the last committed policy, including its version, requested
    /// totals and current handle reduction. Reading it never confirms
    /// the environment for this open or grants a session network access.
    pub fn network_policy(&self) -> Result<NetworkSnapshot, ProfileError> {
        let shared = &self.shared;
        shared.call(|| {
            let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
            Ok(network.policy()?)
        })
    }

    /// Explicitly confirm the host's current network conditions. Concurrent
    /// callers wait their turn and each replaces the preceding policy.
    /// A queued caller is refused once shutdown starts. A stale policy needs
    /// a fresh call. A gate opens only after physical readback.
    /// An unsupported request leaves every setting and condition intact.
    /// Use [crate::info()] to see which features this build supports.
    /// Pass profile totals. This open redistributes them as eligible
    /// sessions change, issuing a new policy version if the divisor changes.
    /// The returned snapshot can therefore become stale without another call.
    /// Inspect the confirmed limits for the requested count, usable count
    /// and any reduction due to process handles at open.
    pub fn configure_network(
        &self,
        settings: NetworkSettings,
        conditions: NetworkConditions,
    ) -> Result<NetworkSnapshot, ProfileError> {
        self.shared
            .call(|| self.shared.confirm_network(settings, conditions))
    }
}

fn contention<T>(cause: TryLockError<T>) -> ProfileError {
    match cause {
        TryLockError::WouldBlock => StoreFailure::Busy.into(),
        TryLockError::Poisoned(_) => ProfileError::Thread,
    }
}

impl Shared {
    pub(crate) fn configuring(&self) -> Result<MutexGuard<'_, NetworkShares>, ProfileError> {
        self.configuration.try_lock().map_err(contention)
    }

    fn confirm_network(
        &self,
        settings: NetworkSettings,
        conditions: NetworkConditions,
    ) -> Result<NetworkSnapshot, ProfileError> {
        let supported = crate::info::supported_network();
        let requested = settings.capabilities();
        let missing = NetworkCapability::ALL
            .into_iter()
            .filter(|&feature| requested.contains(feature) && !supported.contains(feature))
            .collect();
        if missing != NetworkCapabilities::NONE {
            self.check_admission()?;
            return Err(ProfileError::UnsupportedNetwork(missing));
        }
        let refresh = self.discovery.reserve()?;
        let mut members = self.configuring()?;
        self.check_admission()?;
        let network = Network::new(&*self.store, self.store.history(), &self.scheduler);
        let before = network.policy()?;
        let settings = self.account_files(&mut members, settings)?;
        let policy = self.publish_network(&mut members, &before, settings, conditions)?;
        drop(members);
        // Reprobing follows every explicit confirmation, even an equal
        // one. A redistribution on its own keeps the current interface.
        if let Err(error) = refresh.reset() {
            // This is a failed join after a successful policy publication.
            // Preserve the committed answer and fence the open profile.
            self.fail(error);
        }
        Ok(policy)
    }

    // Pins outlive pauses. Count every root, including simultaneous old
    // and new groups, independently of membership in peer allocation.
    fn account_files(
        &self,
        members: &mut NetworkShares,
        settings: NetworkSettings,
    ) -> Result<NetworkSettings, ProfileError> {
        let Some(request) = settings.limits() else {
            return Ok(NetworkSettings::CLOSED);
        };
        let capacity = match self.free_handles {
            Some(free) => {
                let pins = members.account_payloads(self.roots()?.take_payload_pressure());
                ito_engine::network::connection_capacity(free, pins)
            }
            None => u32::MAX,
        };
        Ok(
            NetworkSettings::new(settings.capabilities(), request.with_handle_limit(capacity))
                .unwrap_or(NetworkSettings::CLOSED),
        )
    }

    // Only this open's explicit confirmation can start a redistribution.
    // Keep the same serialization through publication so a concurrent
    // restriction cannot be overwritten by a stale relaxation.
    pub(crate) fn redistribute(&self, now: Instant) -> Result<Duration, ProfileError> {
        let idle = Duration::from_secs(1);
        let mut members = self.configuring()?;
        // No commit yet. Give back the configuration mutex instead of
        // blocking an explicit confirmation behind a busy reader.
        let policy = self.network.try_lock().map_err(contention)?.clone();
        if let Some(before) = policy {
            let current = before.policy();
            let settings = self.account_files(&mut members, current.settings())?;
            if settings != current.settings() {
                members.changed(now);
            }
            let Some(wait) = members.wait(now) else {
                members.published();
                return Ok(idle);
            };
            if !wait.is_zero() {
                return Ok(wait);
            }
            self.check_admission()?;
            if settings != current.settings()
                || current.budget_shares() != members.divisor(settings)
            {
                self.publish_network(&mut members, &before, settings, current.conditions())?;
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
