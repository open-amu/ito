//! DNS and source-address selection run without reserving publication.
//! Only a fresh grant may hand their result to a live shared DHT service.

use super::{NetworkSnapshot, ProfileError, Shared, StoreFailure, Task};
use crate::{
    NetworkCapability,
    resolver::{
        BootstrapDns,
        bootstrap::{Bootstrap, BootstrapRoute, Probe},
    },
};
use ito_libtorrent::{DhtStatus, DiscoveryConfig};
use ito_ports::{acceptance::Scope, network::PeerFamilies};
use ito_runtime::Network;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[cfg(test)]
mod tests;

type Routes = [Option<Arc<BootstrapRoute>>; 2];

/// One profile owns one route per family. Keep the last installed pair
/// through reprobes. The last permit returns its socket before shutdown.
pub(crate) struct PublicDiscovery {
    config: DiscoveryConfig,
    probes: [Probe; 2],
    installed: Mutex<Arc<Routes>>,
    publishing: AtomicBool,
}

/// One short publication or explicit confirmation. Contenders retry on
/// a later turn. No mutex or transaction spans native work. Unwinding
/// releases the reservation without publishing any new DNS answer.
pub(crate) struct Publication<'a>(&'a PublicDiscovery);

impl PublicDiscovery {
    pub(super) fn new(nodes: Bootstrap, resolver: BootstrapDns) -> Self {
        Self {
            config: DiscoveryConfig::pending(),
            probes: [false, true].map(|ipv6| Probe::new(ipv6, nodes.clone(), resolver.clone())),
            installed: Mutex::default(),
            publishing: AtomicBool::new(false),
        }
    }

    pub(crate) fn config(&self) -> DiscoveryConfig {
        self.config.clone()
    }

    pub(crate) fn status(&self) -> [Option<DhtStatus>; 2] {
        // A subscribed family with no possible contact cannot bootstrap
        // on this open. Do not let it hide an actual sibling failure.
        std::array::from_fn(|i| {
            let status = self.config.family_status(i == 1)?;
            Some(if self.probes[i].enabled() {
                status
            } else {
                DhtStatus::Failed
            })
        })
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
        for probe in &self.0.probes {
            probe.refresh();
        }
        *self.0.installed.lock().map_err(|_| ProfileError::Thread)? = Arc::default();
        Ok(self.0.config.update(&[])?)
    }

    fn install(
        self,
        previous: &Routes,
        candidates: Routes,
        dual: bool,
    ) -> Result<(), ProfileError> {
        let service = self.0;
        let subscribed = service.status();
        // The driver takes one complete replacement. Preserve a sibling's
        // installed table even while it is retrying and has no new result.
        let routes: Routes = std::array::from_fn(|i| {
            subscribed[i]?;
            candidates[i].clone().or_else(|| previous[i].clone())
        });
        let nodes: Vec<_> = routes
            .iter()
            .flatten()
            .map(|route| (route.local(), route.nodes(dual)))
            .collect();
        service.config.update(&nodes)?;
        *service.installed.lock().map_err(|_| ProfileError::Thread)? = Arc::new(routes);
        for (i, candidate) in candidates.iter().enumerate() {
            if let Some(route) = candidate
                && service.config.family_status(i == 1) == Some(DhtStatus::Failed)
            {
                service.probes[i].invalidate(route);
            }
        }
        Ok(())
    }
}

impl Drop for Publication<'_> {
    fn drop(&mut self) {
        self.0.publishing.store(false, Ordering::Release);
    }
}

fn pending(families: PeerFamilies, status: [Option<DhtStatus>; 2]) -> [bool; 2] {
    let [v4, v6] = status.map(|s| matches!(s, Some(DhtStatus::Waiting | DhtStatus::Failed)));
    [
        v4 && families != PeerFamilies::Ipv6,
        v6 && families != PeerFamilies::Ipv4,
    ]
}

impl Shared {
    pub(crate) fn bootstrap(
        &self,
        task: &Task,
        policy: &NetworkSnapshot,
        scope: Scope,
        families: PeerFamilies,
    ) -> Result<(), ProfileError> {
        let service = &self.discovery;
        let due = pending(families, service.status());
        let due = [0, 1].map(|i| due[i] && service.probes[i].enabled());
        if !due.contains(&true) {
            return Ok(());
        }
        let previous = service
            .installed
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .clone();
        let id = task.execution().task;
        let history = self.store.history();
        let current = || {
            self.check_admission().is_ok()
                && service
                    .installed
                    .lock()
                    .is_ok_and(|pair| Arc::ptr_eq(&pair, &previous))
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
        let candidates: Routes = std::array::from_fn(|i| {
            due[i].then_some(())?;
            service.probes[i]
                .resolve(|| current() && service.config.family_status(i == 1).is_some())
        });
        if candidates.iter().all(Option::is_none) {
            return Ok(());
        }
        // Never block a transfer on another writer refreshing the same
        // interface. A competing confirmation invalidates this probe.
        let publication = match service.reserve() {
            Err(ProfileError::Storage(StoreFailure::Busy)) => return Ok(()),
            result => result?,
        };
        let _edit = self.exclusive(id)?;
        if !current()
            || candidates.iter().enumerate().any(|(i, candidate)| {
                candidate
                    .as_ref()
                    .is_some_and(|route| !service.probes[i].current(route))
            })
        {
            return Ok(());
        }
        if Network::new(&*self.store, history, &self.scheduler).policy()? != *policy {
            return Ok(());
        }
        let dual = policy
            .policy()
            .settings()
            .capabilities()
            .contains(NetworkCapability::Ipv6);
        publication.install(&previous, candidates, dual)
    }
}
