//! Candidate addresses belong to one public writer. The native roster and
//! every dial still require a new, independently observed transport grant.

use super::{Live, ManagedWrite, Mode, NetworkCapabilities, NetworkCapability, Result};
use crate::DriverError;
use ito_domain::{AddressScope, NetworkLimits, SourcePrivacy};
use ito_lt_sys::{PeerAdmission, PeerOrigin};
use ito_ports::network::{MAX_TRACKER_PEERS, NetworkSequence, PeerFamilies, ProxyEndpoint};
use std::{collections::VecDeque, net::SocketAddr, time::Instant};

#[cfg(test)]
mod tests;

/// The live writer drops every entry on retirement or a change of exit.
/// Closing a route alone retains the previous exit for that comparison.
#[derive(Default)]
pub(in crate::backend::transfer) struct PublicCandidates(Option<Remembered>);

struct Remembered {
    peers: VecDeque<Candidate>,
    proxy: Option<ProxyEndpoint>,
}

struct Candidate {
    peer: SocketAddr,
    origins: NetworkCapabilities,
    offered: NetworkSequence,
}

fn capability(origin: PeerOrigin) -> Option<NetworkCapability> {
    use NetworkCapability::*;
    match origin {
        PeerOrigin::Http => Some(HttpTracker),
        PeerOrigin::Https => Some(HttpsTracker),
        PeerOrigin::Udp => Some(UdpTracker),
        PeerOrigin::Dht => Some(Dht),
        PeerOrigin::Pex => Some(Pex),
        PeerOrigin::Multicast => None,
    }
}

impl PublicCandidates {
    pub(super) fn install(&mut self, mode: Mode, proxy: Option<ProxyEndpoint>) {
        if mode != Mode::Trackers(SourcePrivacy::Public) {
            self.0 = None;
        } else if self.0.as_ref().is_none_or(|list| list.proxy != proxy) {
            self.0 = Some(Remembered {
                peers: VecDeque::new(),
                proxy,
            });
        }
    }

    // Only dials already offered to this unchanged roster belong to its
    // new sequence. An interrupted batch may still have unoffered peers.
    pub(super) fn retain_offers(&mut self, old: NetworkSequence, next: NetworkSequence) {
        if let Some(list) = &mut self.0 {
            for entry in &mut list.peers {
                if entry.offered == old {
                    entry.offered = next;
                }
            }
        }
    }

    pub(super) fn remember(
        &mut self,
        offered: NetworkSequence,
        source: PeerOrigin,
        peers: &[SocketAddr],
    ) {
        let (Some(list), Some(origin)) = (&mut self.0, capability(source)) else {
            return;
        };
        for &peer in peers {
            // The same address can be independently supplied by a
            // tracker and by discovery. Keep one dial per sequence.
            let origins = list
                .peers
                .iter()
                .position(|entry| entry.peer == peer)
                .and_then(|index| list.peers.remove(index))
                .map_or(NetworkCapabilities::NONE, |entry| entry.origins);
            let capacity = MAX_TRACKER_PEERS.max(NetworkLimits::MAX_SESSION_CONNECTIONS as usize);
            if list.peers.len() == capacity {
                list.peers.pop_front();
            }
            list.peers.push_back(Candidate {
                peer,
                origins: NetworkCapability::ALL
                    .into_iter()
                    .filter(|&source| source == origin || origins.contains(source))
                    .collect(),
                offered,
            });
        }
    }

    pub(super) fn discard_candidates(&mut self, source: PeerOrigin) {
        let (Some(list), Some(origin)) = (&mut self.0, capability(source)) else {
            return;
        };
        let remaining: NetworkCapabilities = NetworkCapability::ALL
            .into_iter()
            .filter(|&source| source != origin)
            .collect();
        list.peers.retain_mut(|entry| {
            entry.origins = entry.origins.intersect(remaining);
            entry.origins != NetworkCapabilities::NONE
        });
    }

    fn offer(
        &mut self,
        sequence: NetworkSequence,
        caps: NetworkCapabilities,
        families: PeerFamilies,
        mut connect: impl FnMut(PeerOrigin, &[SocketAddr]) -> Result<PeerAdmission>,
    ) -> Result<()> {
        let Some(list) = &mut self.0 else {
            return Ok(());
        };
        use PeerOrigin::*;
        for source in [Https, Http, Udp, Dht, Pex] {
            let Some(origin) = capability(source).filter(|&origin| caps.contains(origin)) else {
                continue;
            };
            let peers: Vec<_> = list
                .peers
                .iter()
                .rev()
                .filter(|entry| {
                    // A new native roster sees one offer per endpoint.
                    // Prefer a surviving origin when DHT can turn over
                    // without replacing this grant.
                    if origin == NetworkCapability::Dht
                        && caps.contains(NetworkCapability::Pex)
                        && entry.origins.contains(NetworkCapability::Pex)
                    {
                        return false;
                    }
                    entry.origins.contains(origin)
                        && entry.offered != sequence
                        && families.allows(entry.peer)
                        && AddressScope::public_peer(entry.peer)
                        && (entry.peer.is_ipv4()
                            || (list.proxy.is_none()
                                && origin != NetworkCapability::UdpTracker
                                && caps.contains(NetworkCapability::Ipv6)))
                })
                .map(|entry| entry.peer)
                .collect();
            for page in peers.chunks(MAX_TRACKER_PEERS) {
                match connect(source, page)? {
                    PeerAdmission::Accepted | PeerAdmission::Full => {
                        // A busy later page must not repeat this one.
                        for entry in &mut list.peers {
                            if page.contains(&entry.peer) {
                                entry.offered = sequence;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

impl<W: ManagedWrite> Live<W> {
    // Only start_transfer serializes the latest intent with a new dial.
    // Never replay from an idle disk turn, which could race a committed pause.
    pub(in crate::backend::transfer) fn reoffer(&mut self, mode: Mode) -> Result<()> {
        self.refresh_candidates()?;
        if self
            .candidates
            .0
            .as_ref()
            .is_none_or(|list| list.peers.is_empty())
        {
            return Ok(());
        }
        let Some(action) = self.route.verified() else {
            return Err(DriverError::Unauthorized);
        };
        if !self.permits_policy(mode, action) {
            return Err(DriverError::Unauthorized);
        }
        let settings = action.settings();
        let sequence = action.sequence;
        let result = self.measure(mode).and_then(|(actual, _)| {
            if actual != settings {
                return Err(DriverError::Native);
            }
            self.candidates.offer(
                sequence,
                settings.capabilities(),
                self.ingress.families(actual),
                |source, peers| Ok(self.native.connect_peers(source, peers)?),
            )
        });
        match result {
            Ok(()) => Ok(()),
            Err(DriverError::Pending) => Err(DriverError::Pending),
            Err(_) => {
                self.cooldown
                    .fail(Instant::now(), super::cooldown::Scope::Transport);
                self.withdraw_transport()?;
                Err(DriverError::Pending)
            }
        }
    }
}
