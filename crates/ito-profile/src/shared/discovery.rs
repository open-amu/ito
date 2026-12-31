//! DNS and source-address selection run without reserving publication.
//! Only a fresh grant may hand their result to a live shared DHT service.

use super::{NetworkSnapshot, ProfileError, Shared, StoreFailure, Task};
use crate::{
    Resolver,
    resolver::bootstrap::{Bootstrap, Probe},
};
use ito_libtorrent::{DhtStatus, DiscoveryConfig};
use ito_ports::acceptance::Scope;
use ito_runtime::Network;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// One profile, one IPv4 service. Every public writer may take one
/// registration. The last permit returns the socket before shutdown.
pub(crate) struct PublicDiscovery {
    config: DiscoveryConfig,
    probe: Probe,
    publishing: AtomicBool,
}

/// One short publication or explicit confirmation. Contenders retry on
/// a later turn. No mutex or transaction spans native work. Unwinding
/// releases the reservation without publishing any new DNS answer.
pub(crate) struct Publication<'a>(&'a PublicDiscovery);

impl PublicDiscovery {
    pub(super) fn new(nodes: Bootstrap, resolver: Arc<dyn Resolver>) -> Self {
        Self {
            config: DiscoveryConfig::pending_ipv4(),
            probe: Probe::new(nodes, resolver),
            publishing: AtomicBool::new(false),
        }
    }

    pub(crate) fn config(&self) -> DiscoveryConfig {
        self.config.clone()
    }

    pub(crate) fn status(&self) -> Option<DhtStatus> {
        self.config.ipv4_status()
    }

    pub(crate) fn reserve(&self) -> Result<Publication<'_>, ProfileError> {
        self.publishing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| StoreFailure::Busy)?;
        Ok(Publication(self))
    }
}

impl Publication<'_> {
    pub(crate) fn reset(self) -> Result<(), ProfileError> {
        self.0.probe.refresh();
        Ok(self.0.config.update_ipv4(None)?)
    }
}

impl Drop for Publication<'_> {
    fn drop(&mut self) {
        self.0.publishing.store(false, Ordering::Release);
    }
}

impl Shared {
    pub(crate) fn bootstrap(
        &self,
        task: &Task,
        policy: &NetworkSnapshot,
        scope: Scope,
    ) -> Result<(), ProfileError> {
        let service = &self.discovery;
        let Some(status) = service.status() else {
            return Ok(());
        };
        if status == DhtStatus::Active {
            return Ok(());
        }
        let id = task.execution().task;
        let history = self.store.history();
        let current = || {
            self.check_admission().is_ok()
                && self
                    .network
                    .lock()
                    .is_ok_and(|cached| cached.as_ref() == Some(policy))
                && self
                    .store
                    .owner_scope(history, id)
                    .is_ok_and(|owner| owner == Some(scope))
                && self.task(id).as_ref() == Ok(task)
        };
        let Some(route) = service.probe.resolve(current) else {
            return Ok(());
        };
        // Never block a transfer on another writer refreshing the same
        // interface. A competing confirmation invalidates this probe.
        let _publication = match service.reserve() {
            Err(ProfileError::Storage(StoreFailure::Busy)) => return Ok(()),
            result => result?,
        };
        let _edit = self.exclusive(id)?;
        if !service.probe.current(&route) || !current() {
            return Ok(());
        }
        if Network::new(&*self.store, history, &self.scheduler).policy()? != *policy {
            return Ok(());
        }
        service
            .config
            .update_ipv4(Some((route.local(), route.nodes())))?;
        if service.status() == Some(DhtStatus::Failed) {
            service.probe.invalidate(&route);
        }
        Ok(())
    }
}
