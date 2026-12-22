//! The transports charge all wire bytes and bencode tokens. Only distinct
//! eligible endpoints consume the separate candidate budget.

use super::{MAX_TRACKER_PEERS, Result, TrackerError, TrackerReply};
use ito_domain::AddressScope;
use std::net::{Ipv4Addr, SocketAddrV4};

pub(super) struct Peers {
    accepted: Vec<SocketAddrV4>,
    requested: usize,
}

impl Peers {
    pub(super) fn new(want: u16) -> Self {
        Self {
            accepted: Vec::new(),
            requested: usize::from(want).min(MAX_TRACKER_PEERS),
        }
    }

    pub(super) fn compact(&mut self, data: &[u8]) -> Result<()> {
        let (groups, remainder) = data.as_chunks::<6>();
        if !remainder.is_empty() {
            return Err(TrackerError::Malformed);
        }
        for &[a, b, c, d, high, low] in groups {
            if self.accepted.len() == self.requested {
                break;
            }
            self.offer(Ipv4Addr::new(a, b, c, d), u16::from_be_bytes([high, low]));
        }
        Ok(())
    }

    pub(super) fn offer(&mut self, ip: Ipv4Addr, port: u16) {
        if self.accepted.len() == self.requested
            || port < 1024
            || AddressScope::classify(ip.into()) != AddressScope::Global
        {
            return;
        }
        let peer = SocketAddrV4::new(ip, port);
        if !self.accepted.contains(&peer) {
            self.accepted.push(peer);
        }
    }

    pub(super) fn finish(self, interval: u32) -> Result<TrackerReply> {
        if interval == 0 {
            return Err(TrackerError::Malformed);
        }
        Ok(TrackerReply {
            interval: interval.max(30),
            peers: self.accepted,
        })
    }
}
