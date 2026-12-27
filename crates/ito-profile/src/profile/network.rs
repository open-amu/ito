//! Reconcile an ambiguous policy write before any thread can continue to
//! rely on an old authorization. Network confirmation lasts for this open.

use super::ManagedProfile;
use crate::{NetworkConditions, NetworkSettings, ProfileError};
use ito_ports::{store::StoreFailure, watch::WatchStore};
use ito_runtime::{Network, NetworkSnapshot};

impl ManagedProfile {
    /// Explicitly confirm the host's current network conditions. A stale
    /// policy requires a fresh call. A gate opens only after physical readback.
    pub fn configure_network(
        &mut self,
        settings: NetworkSettings,
        conditions: NetworkConditions,
    ) -> Result<NetworkSnapshot, ProfileError> {
        let shared = &self.shared;
        shared.ensure_open()?;
        let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
        let before = network.policy()?;
        let next = match network.configure_shared(&before, settings, conditions, crate::SESSIONS) {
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
        shared.store.wake();
        Ok(next)
    }
}
