//! All wire bytes and bencode tokens are charged even when candidates
//! cannot join the shared, family-aware admission budget.

use super::{MAX_TRACKER_PEERS, PeerFamilies, Result, TrackerError, TrackerReply};
use ito_domain::AddressScope;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

pub(super) struct Peers {
    accepted: Vec<SocketAddr>,
    requested: usize,
    families: PeerFamilies,
}

impl Peers {
    pub(super) fn new(want: u16, families: PeerFamilies) -> Self {
        Self {
            accepted: Vec::new(),
            requested: usize::from(want).min(MAX_TRACKER_PEERS),
            families,
        }
    }

    pub(super) fn compact_v4(&mut self, data: &[u8]) -> Result<()> {
        let (groups, remainder) = data.as_chunks::<6>();
        if !remainder.is_empty() {
            return Err(TrackerError::Malformed);
        }
        for &[octets @ .., high, low] in groups {
            if !self.has_room(false) {
                break;
            }
            self.offer(
                Ipv4Addr::from(octets).into(),
                u16::from_be_bytes([high, low]),
            );
        }
        Ok(())
    }

    pub(super) fn compact_v6(&mut self, data: &[u8]) -> Result<()> {
        let (groups, remainder) = data.as_chunks::<18>();
        if !remainder.is_empty() {
            return Err(TrackerError::Malformed);
        }
        for &[octets @ .., high, low] in groups {
            if !self.has_room(true) {
                break;
            }
            self.offer(
                Ipv6Addr::from(octets).into(),
                u16::from_be_bytes([high, low]),
            );
        }
        Ok(())
    }

    // A tracker can send an entire family's compact list before the other.
    // Split a full budget fairly, letting either family use all spare room.
    fn has_room(&self, ipv6: bool) -> bool {
        if matches!(
            (self.families, ipv6),
            (PeerFamilies::Ipv4, true) | (PeerFamilies::Ipv6, false)
        ) {
            return false;
        }
        self.accepted.len() < self.requested
            || (self.families == PeerFamilies::Dual
                && self.accepted.iter().filter(|p| p.is_ipv6() == ipv6).count()
                    < self.requested / 2)
    }

    pub(super) fn offer(&mut self, ip: IpAddr, port: u16) {
        let peer = SocketAddr::new(ip, port);
        if !self.has_room(ip.is_ipv6())
            || !AddressScope::public_peer(peer)
            || self.accepted.contains(&peer)
        {
            return;
        }
        if self.accepted.len() == self.requested {
            let Some(slot) = self
                .accepted
                .iter()
                .rposition(|p| p.is_ipv6() != ip.is_ipv6())
            else {
                return;
            };
            self.accepted.remove(slot);
        }
        self.accepted.push(peer);
    }

    pub(super) fn finish(self, interval: u32, min_interval: u32) -> Result<TrackerReply> {
        if interval == 0 {
            return Err(TrackerError::Malformed);
        }
        Ok(TrackerReply {
            interval: interval.max(min_interval).max(30),
            min_interval,
            peers: self.accepted,
        })
    }
}
