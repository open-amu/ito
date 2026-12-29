//! One grant owns at most two independently bound DHT workers. Replacing
//! or withdrawing it joins both before another grant can start.

use super::{Live, ManagedWrite, NetworkCapabilities, NetworkCapability, Result};
use crate::backend::{DiscoveryConfig, DriverError};
use ito_domain::AddressScope;
use ito_lt_sys::{DiscoverySession, NativeError, PeerAdmission, PeerOrigin};
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(in crate::backend::transfer) struct Discovery {
    workers: Vec<DiscoverySession>,
    next: Option<Instant>,
}

impl Discovery {
    pub(super) fn activate(
        &mut self,
        caps: NetworkCapabilities,
        config: Option<&DiscoveryConfig>,
        listener: Option<&crate::ListenerConfig>,
    ) -> Result<()> {
        if caps.contains(NetworkCapability::Dht) {
            let config = config.ok_or(DriverError::Unauthorized)?;
            self.workers = config.open(listener, caps.contains(NetworkCapability::Ipv6))?;
        }
        self.next = None;
        Ok(())
    }

    pub(in crate::backend::transfer) fn stop(&mut self) -> Result<()> {
        self.next = None;
        let mut result = Ok(());
        for worker in self.workers.drain(..) {
            result = result.and(worker.close());
        }
        Ok(result?)
    }

    pub(super) fn matches(&self, expected: bool) -> bool {
        self.workers.is_empty() != expected
            && self.workers.iter().all(|worker| {
                worker
                    .status()
                    .is_ok_and(|s| s.running && !s.lost && s.read_only && s.port >= 1024)
            })
    }

    fn poll(&mut self, index: usize, topic: [u8; 20]) -> Result<Option<Vec<SocketAddr>>> {
        let worker = &mut self.workers[index];
        let status = worker.status()?;
        if !status.running || status.lost || !status.read_only {
            return Err(DriverError::Native);
        }
        if !status.bootstrapped {
            return Ok(None);
        }
        match worker.lookup(topic) {
            Ok(()) | Err(NativeError::Busy) => {}
            Err(error) => return Err(error.into()),
        }
        let Some(reply) = worker.poll()? else {
            return Ok(None);
        };
        if reply.topic != topic {
            return Err(DriverError::Unauthorized);
        }
        Ok(Some(reply.peers))
    }
}

impl<W: ManagedWrite> Live<W> {
    pub(in crate::backend::transfer) fn discover(&mut self) -> Result<()> {
        let Some(caps) = self.route.discovery() else {
            return Ok(());
        };
        let now = Instant::now();
        if self.discovery.next.is_some_and(|at| now < at) {
            return Ok(());
        }
        self.discovery.next = now.checked_add(Duration::from_millis(250));
        if let Err(error) = self.ingest_discovery(caps) {
            if error == DriverError::Pending {
                return Ok(());
            }
            self.cooldown.start(now);
            // Never continue with partial observations or stale candidates.
            self.withdraw_transport()?;
            return Ok(());
        }
        Ok(())
    }

    fn ingest_discovery(&mut self, caps: NetworkCapabilities) -> Result<()> {
        if caps.contains(NetworkCapability::Dht) {
            let topic = self.native.tracker_identity()?.info_hash;
            for index in 0..self.discovery.workers.len() {
                if let Some(peers) = self.discovery.poll(index, topic)? {
                    self.accept_candidates(PeerOrigin::Dht, peers)?;
                }
            }
        }
        if caps.contains(NetworkCapability::LocalDiscovery) {
            let topic = self.native.tracker_identity()?.info_hash;
            let peers = self.ingress.discover(topic)?;
            if !peers.is_empty() {
                let peers: Vec<_> = peers.into_iter().map(SocketAddr::V4).collect();
                self.native.connect_peers(PeerOrigin::Multicast, &peers)?;
            }
        }
        if caps.contains(NetworkCapability::Pex) {
            let peers = self.native.poll_pex()?;
            self.accept_candidates(PeerOrigin::Pex, peers)?;
        }
        Ok(())
    }

    fn accept_candidates(&mut self, origin: PeerOrigin, mut peers: Vec<SocketAddr>) -> Result<()> {
        peers.retain(|peer| AddressScope::public_peer(*peer));
        peers.sort_unstable();
        peers.dedup();
        if !peers.is_empty() {
            match self.native.connect_peers(origin, &peers)? {
                PeerAdmission::Accepted => {
                    if let Some(action) = self.route.verified() {
                        self.candidates.remember(action.sequence, origin, &peers);
                    }
                }
                PeerAdmission::Full => {}
            }
        }
        Ok(())
    }
}
