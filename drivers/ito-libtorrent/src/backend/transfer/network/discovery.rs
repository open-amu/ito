//! A discovery worker has the lifetime of one applied grant. A roster can
//! grow only while the corresponding selection is still transferring.

use super::{Live, ManagedWrite, NetworkCapabilities, NetworkCapability, Result};
use crate::backend::{DiscoveryConfig, DriverError};
use ito_domain::AddressScope;
use ito_lt_sys::{DiscoverySession, NativeError, PeerAdmission, PeerOrigin};
use std::{
    net::SocketAddrV4,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(in crate::backend::transfer) struct Discovery {
    worker: Option<DiscoverySession>,
    next: Option<Instant>,
    retry: Option<Instant>,
}

impl Discovery {
    pub(super) fn activate(
        &mut self,
        caps: NetworkCapabilities,
        config: Option<&DiscoveryConfig>,
    ) -> Result<()> {
        if caps.contains(NetworkCapability::Dht) {
            let config = config.ok_or(DriverError::Unauthorized)?;
            self.worker = Some(config.open().inspect_err(|_| self.backoff())?);
        }
        self.next = None;
        Ok(())
    }

    fn backoff(&mut self) {
        self.retry = Instant::now().checked_add(Duration::from_secs(30));
    }

    pub(super) fn available(&self) -> bool {
        self.retry.is_none_or(|after| Instant::now() >= after)
    }

    pub(in crate::backend::transfer) fn stop(&mut self) -> Result<()> {
        if let Some(worker) = self.worker.take() {
            worker.close()?;
        }
        Ok(())
    }

    pub(super) fn matches(&self, expected: bool) -> bool {
        match &self.worker {
            None => !expected,
            Some(worker) => {
                expected
                    && worker
                        .status()
                        .is_ok_and(|s| s.running && !s.lost && s.read_only && s.port >= 1024)
            }
        }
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
            self.discovery.backoff();
            // Never continue with partial observations or stale candidates.
            self.withdraw_transport()?;
            return Ok(());
        }
        Ok(())
    }

    fn ingest_discovery(&mut self, caps: NetworkCapabilities) -> Result<()> {
        if let Some(worker) = self.discovery.worker.as_mut() {
            let status = worker.status()?;
            if !status.running || status.lost || !status.read_only {
                return Err(DriverError::Native);
            }
            if status.bootstrapped {
                let topic = self.native.tracker_identity()?.info_hash;
                match worker.lookup(topic) {
                    Ok(()) | Err(NativeError::Busy) => {}
                    Err(error) => return Err(error.into()),
                }
                if let Some(reply) = worker.poll()? {
                    if reply.topic != topic {
                        return Err(DriverError::Unauthorized);
                    }
                    self.accept_candidates(PeerOrigin::Dht, reply.peers)?;
                }
            }
        }
        if caps.contains(NetworkCapability::LocalDiscovery) {
            let topic = self.native.tracker_identity()?.info_hash;
            let peers = self.ingress.discover(topic)?;
            if !peers.is_empty() {
                self.native.connect_peers(PeerOrigin::Multicast, &peers)?;
            }
        }
        if caps.contains(NetworkCapability::Pex) {
            let peers = self.native.poll_pex()?;
            self.accept_candidates(PeerOrigin::Pex, peers)?;
        }
        Ok(())
    }

    fn accept_candidates(
        &mut self,
        origin: PeerOrigin,
        mut peers: Vec<SocketAddrV4>,
    ) -> Result<()> {
        peers.retain(|peer| {
            peer.port() >= 1024
                && AddressScope::classify((*peer.ip()).into()) == AddressScope::Global
        });
        peers.sort_unstable();
        peers.dedup();
        if !peers.is_empty() {
            match self.native.connect_peers(origin, &peers)? {
                PeerAdmission::Accepted | PeerAdmission::Full => {}
            }
        }
        Ok(())
    }
}
