//! Reconcile an ambiguous policy write before any thread can continue to
//! rely on an old authorization. Network confirmation lasts for this open.

#[cfg(test)]
mod tests;

use super::ManagedProfile;
use crate::{NetworkConditions, NetworkSettings, ProfileError};
use ito_ports::{store::StoreFailure, watch::WatchStore};
use ito_runtime::{Network, NetworkSnapshot};

impl ManagedProfile {
    /// Explicitly confirm the host's current network conditions. Concurrent
    /// callers wait their turn and each replaces the preceding policy.
    /// A queued caller is refused once shutdown starts. A stale policy needs
    /// a fresh call. A gate opens only after physical readback.
    pub fn configure_network(
        &self,
        settings: NetworkSettings,
        conditions: NetworkConditions,
    ) -> Result<NetworkSnapshot, ProfileError> {
        self.shared.call(|| {
            let shared = &self.shared;

            // A second confirmation must neither plan against the same predecessor
            // nor publish a restriction before an older relaxation reaches the cache.
            // Sessions only need the cache and remain free to read it during a commit.
            let configuration = self.configuration.try_lock().map_err(|cause| match cause {
                std::sync::TryLockError::WouldBlock => StoreFailure::Busy.into(),
                std::sync::TryLockError::Poisoned(_) => ProfileError::Thread,
            })?;
            shared.check_admission()?;
            let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
            let before = network.policy()?;
            let next =
                match network.configure_shared(&before, settings, conditions, crate::SESSIONS) {
                    Ok(next) => next,
                    Err(ito_runtime::WorkerError::Storage(
                        cause @ (StoreFailure::StalePlan | StoreFailure::OutcomeUnknown),
                    )) => {
                        // Never leave a cached relaxation in effect after an ambiguous write.
                        let observed = network.policy();
                        match observed {
                            Ok(current)
                                if current.policy().settings() == settings
                                    && current.policy().conditions() == conditions
                                    && current.policy().budget_shares() == crate::SESSIONS =>
                            {
                                current
                            }
                            _ => {
                                shared.fail(cause.into());
                                return Err(cause.into());
                            }
                        }
                    }
                    Err(error) => return Err(error.into()),
                };
            *shared.network.lock().map_err(|_| ProfileError::Thread)? = Some(next.clone());
            drop(configuration);
            shared.store.wake();
            Ok(next)
        })
    }
}
