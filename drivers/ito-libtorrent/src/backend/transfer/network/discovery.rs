//! A verified public writer borrows one permit per authorized family.
//! The shared UDP service supplies candidates but never admits peers.

use super::{Live, ManagedWrite, NetworkCapabilities, NetworkCapability, Result};
use crate::backend::{DiscoveryConfig, DriverError, discovery::Permit};
use ito_domain::AddressScope;
use ito_lt_sys::{PeerAdmission, PeerOrigin};
use ito_ports::sources::ContentId;
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

// An outbound grant may start an unpinned table. A registered
// listener still requires its own authorization.
pub(super) fn v6_table(caps: NetworkCapabilities, pinned: bool) -> bool {
    (!pinned || caps.contains(NetworkCapability::Listen)) && caps.contains(NetworkCapability::Ipv6)
}

#[derive(Default)]
pub(in crate::backend::transfer) struct Discovery {
    permits: Vec<(Permit, u64)>,
    topic: Option<[u8; 20]>,
    ipv6: bool,
    unconfirmed: bool,
    next: Option<Instant>,
}

impl Discovery {
    pub(super) fn activate(
        &mut self,
        caps: NetworkCapabilities,
        enrollment: Option<(&DiscoveryConfig, ContentId)>,
        listener: Option<&crate::ListenerConfig>,
    ) -> Result<()> {
        if !caps.contains(NetworkCapability::Dht) {
            return Ok(());
        }
        let (config, identity) = enrollment.ok_or(DriverError::Unauthorized)?;
        // The writer has already checked the full content ID. Match
        // libtorrent's first outbound handshake, including v1 on hybrids.
        let topic = match identity {
            ContentId::V1(hash) | ContentId::Hybrid { v1: hash, .. } => hash,
            ContentId::V2(hash) => std::array::from_fn(|i| hash[i]),
        };
        let ipv6 = v6_table(caps, listener.is_some());
        if self.topic == Some(topic) && self.ipv6 == ipv6 && self.matches(true) {
            return Ok(());
        }
        self.stop()?;
        self.permits = config
            .open(listener, ipv6, topic)
            .inspect_err(|error| {
                if *error == DriverError::Native {
                    self.unconfirmed = true;
                }
            })?
            .into_iter()
            .map(|permit| {
                let generation = permit.generation();
                (permit, generation)
            })
            .collect();
        self.ipv6 = ipv6;
        self.topic = Some(topic);
        Ok(())
    }

    pub(super) fn unpublish(&self) -> Result<()> {
        // Continue to the other family even after an uncertain join.
        let mut result = Ok(());
        for (permit, _) in &self.permits {
            result = result.and(permit.unpublish());
        }
        result
    }

    pub(in crate::backend::transfer) fn stop(&mut self) -> Result<()> {
        self.next = None;
        self.topic = None;
        for (permit, _) in self.permits.drain(..) {
            if permit.close().is_err() {
                self.unconfirmed = true;
            }
        }
        if self.unconfirmed {
            return Err(DriverError::Native);
        }
        Ok(())
    }

    pub(in crate::backend::transfer) fn health(&self) -> Option<crate::DhtStatus> {
        use crate::DhtStatus::*;
        self.permits
            .iter()
            .map(|(permit, _)| permit.health())
            .reduce(|a, b| match (a, b) {
                (Active, _) | (_, Active) => Active,
                (Waiting, _) | (_, Waiting) => Waiting,
                (Failed, Failed) => Failed,
            })
    }

    pub(super) fn matches(&self, expected: bool) -> bool {
        !self.unconfirmed
            && self.topic.is_some() == expected
            && self.permits.is_empty() != expected
            && self.permits.iter().all(|(permit, _)| permit.confirmed())
    }
}

impl<W: ManagedWrite> Live<W> {
    // The same registration can receive new rates and limits. Fence
    // the old route sequence without churning its authorized UDP worker.
    pub(super) fn restrict_discovery(&mut self, caps: NetworkCapabilities) -> Result<()> {
        if caps.contains(NetworkCapability::Dht)
            && self.discovery.ipv6 == caps.contains(NetworkCapability::Ipv6)
            && self.discovery.matches(true)
        {
            return self.discovery.unpublish();
        }
        self.candidates.discard_candidates(PeerOrigin::Dht);
        self.discovery.stop()
    }

    pub(super) fn refresh_candidates(&mut self) -> Result<()> {
        for (permit, generation) in &mut self.discovery.permits {
            let current = permit.generation();
            if *generation != current {
                self.candidates.discard_candidates(PeerOrigin::Dht);
                self.native.discard_candidates(PeerOrigin::Dht)?;
                *generation = current;
            }
        }
        Ok(())
    }

    pub(in crate::backend::transfer) fn discover(&mut self) -> Result<()> {
        let Some(caps) = self.route.discovery() else {
            return Ok(());
        };
        let now = Instant::now();
        if let Err(error) = self.ingest_discovery(caps, now) {
            if error == DriverError::Pending {
                return Ok(());
            }
            self.cooldown.fail(now, super::cooldown::Scope::Transport);
            // Never continue with partial observations or stale candidates.
            self.withdraw_transport()?;
            return Ok(());
        }
        Ok(())
    }

    fn ingest_discovery(&mut self, caps: NetworkCapabilities, now: Instant) -> Result<()> {
        // Withdrawal precedes the poll timer. A tracker can supply another
        // batch on this same turn and the roster will retry prior entries.
        self.refresh_candidates()?;
        if self.discovery.next.is_some_and(|at| now < at) {
            return Ok(());
        }
        self.discovery.next = now.checked_add(Duration::from_millis(250));
        if caps.contains(NetworkCapability::Dht) {
            let topic = self.native.tracker_identity()?.info_hash;
            if self.discovery.topic != Some(topic) {
                return Err(DriverError::Unauthorized);
            }
            let listener = if caps.contains(NetworkCapability::Listen) {
                self.ingress.confirmed()
            } else {
                None
            };
            for index in 0..self.discovery.permits.len() {
                let page = self.discovery.permits[index]
                    .0
                    .collect_at(Instant::now(), listener)?;
                self.refresh_candidates()?;
                if let Some((generation, peers)) = page
                    && self.discovery.permits[index].1 == generation
                {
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
