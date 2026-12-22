//! Wire limits apply before filtering. A tracker may return duplicates or
//! unusable endpoints, but none can authorize a DNS lookup or a connection.

use super::{MAX_TRACKER_PEERS, Result, TrackerError, TrackerReply};
use ito_domain::AddressScope;
use std::net::{Ipv4Addr, SocketAddrV4};

pub(super) struct Peers {
    accepted: Vec<SocketAddrV4>,
    requested: usize,
    supplied: usize,
}

impl Peers {
    pub(super) fn new(want: u16) -> Self {
        Self {
            accepted: Vec::new(),
            requested: usize::from(want),
            supplied: 0,
        }
    }

    pub(super) fn compact(&mut self, data: &[u8]) -> Result<()> {
        let (groups, remainder) = data.as_chunks::<6>();
        if !remainder.is_empty() {
            return Err(TrackerError::Malformed);
        }
        for &[a, b, c, d, high, low] in groups {
            self.offer(
                Some(Ipv4Addr::new(a, b, c, d)),
                u16::from_be_bytes([high, low]),
            )?;
        }
        Ok(())
    }

    pub(super) fn offer(&mut self, address: Option<Ipv4Addr>, port: u16) -> Result<()> {
        self.supplied = self
            .supplied
            .checked_add(1)
            .filter(|n| *n <= MAX_TRACKER_PEERS)
            .ok_or(TrackerError::Limit)?;
        let Some(ip) = address else { return Ok(()) };
        if port < 1024 || AddressScope::classify(ip.into()) != AddressScope::Global {
            return Ok(());
        }
        let peer = SocketAddrV4::new(ip, port);
        if self.accepted.len() < self.requested && !self.accepted.contains(&peer) {
            self.accepted.push(peer);
        }
        Ok(())
    }

    pub(super) fn finish(self, interval: u32) -> Result<TrackerReply> {
        // Do not poll faster than the station asks. A longer interval cannot
        // be truncated safely to the scheduler's one-day ceiling.
        let interval = match interval {
            0 => return Err(TrackerError::Malformed),
            1..=86_400 => interval.max(30),
            _ => return Err(TrackerError::Limit),
        };
        Ok(TrackerReply {
            interval,
            peers: self.accepted,
        })
    }
}
