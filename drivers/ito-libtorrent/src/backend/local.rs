//! One confirmed public binding owns one explicit, local-only BEP 14
//! membership. No timer, pending candidate or socket survives this grant.

mod datagram;
mod sockets;
mod subnet;

#[cfg(test)]
mod tests;

use super::{DriverError, Result};
use sockets::Sockets;
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    time::{Duration, Instant},
};
use subnet::Subnet;

const PERIOD: Duration = Duration::from_secs(300);
const POLL_LIMIT: usize = 32;

pub(super) struct LocalDiscovery {
    sockets: Sockets,
    topic: [u8; 20],
    listener: u16,
    subnet: Subnet,
    last: Option<Instant>,
}

impl LocalDiscovery {
    pub(super) fn validate(local: Ipv4Addr, prefix: u8) -> Result<()> {
        Subnet::new(local, prefix).map(|_| ())
    }

    pub(super) fn matches(&self, topic: [u8; 20]) -> bool {
        self.topic == topic
    }

    /// Call only after authorizing the public topic, local range and a
    /// physically observed listener. Replacing any of them requires close.
    pub(super) fn open(
        local: Ipv4Addr,
        prefix: u8,
        topic: [u8; 20],
        listener: u16,
        #[cfg(windows)] interface: std::num::NonZeroU32,
    ) -> Result<Self> {
        if listener < 1024 || topic == [0; 20] {
            return Err(DriverError::Invalid);
        }
        let subnet = Subnet::new(local, prefix)?;
        let sockets = Sockets::open(
            local,
            #[cfg(windows)]
            interface,
        )
        .map_err(|_| DriverError::Native)?;
        let owner = Self {
            sockets,
            topic,
            listener,
            subnet,
            last: None,
        };
        owner.verify()?;
        Ok(owner)
    }

    /// Validate the physical group binding and the unicast source interface.
    pub(super) fn verify(&self) -> Result<()> {
        self.sockets
            .verify(self.subnet.local())
            .map_err(|_| DriverError::Native)
    }

    /// Send once per interval. Calling early returns the remaining wait.
    pub(super) fn announce(&mut self) -> Result<Duration> {
        self.announce_at(Instant::now())
    }

    fn announce_at(&mut self, now: Instant) -> Result<Duration> {
        self.verify()?;
        if let Some(last) = self.last {
            let remaining = PERIOD.saturating_sub(now.saturating_duration_since(last));
            if !remaining.is_zero() {
                return Ok(remaining);
            }
        }
        self.last = Some(now);
        let message = datagram::announcement(&self.topic, self.listener);
        self.sockets
            .send(message.as_bytes())
            .map_err(|_| DriverError::Native)?;
        Ok(PERIOD)
    }

    /// Return suggestions only. Every eventual dial still needs a separate
    /// admission under the same grant. Malformed datagrams consume budget.
    pub(super) fn poll(&mut self) -> Result<Vec<SocketAddrV4>> {
        self.verify()?;
        suggestions(&self.subnet, &self.topic, |buffer| {
            self.sockets.read(buffer)
        })
    }

    /// Leave immediately. Drop releases both sockets even on a leave error.
    pub(super) fn close(self) -> Result<()> {
        self.sockets
            .leave(self.subnet.local())
            .map_err(|_| DriverError::Native)
    }
}

fn suggestions(
    subnet: &Subnet,
    topic: &[u8; 20],
    mut read: impl FnMut(&mut [u8]) -> std::io::Result<Option<(usize, SocketAddrV4)>>,
) -> Result<Vec<SocketAddrV4>> {
    let mut peers = Vec::new();
    let mut buffer = [0; datagram::MAX_BYTES + 1];
    for _ in 0..POLL_LIMIT {
        let (size, from) = match read(&mut buffer) {
            Ok(Some(packet)) => packet,
            Ok(None) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(_) => return Err(DriverError::Native),
        };
        if !subnet.accepts(from) {
            continue;
        }
        if let Some(port) = datagram::port(&buffer[..size], topic) {
            let peer = SocketAddrV4::new(*from.ip(), port);
            if !peers.contains(&peer) {
                peers.push(peer);
            }
        }
    }
    Ok(peers)
}
