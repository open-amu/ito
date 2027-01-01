//! One explicit NAT-PMP grant per listener. Mapping is independent of peer
//! discovery and never probes a default router or follows a changed route.

mod exchange;
mod grant;
mod lifetime;
mod packet;
mod port;
mod socket;
#[cfg(test)]
mod tests;

use super::DriverError;
use exchange::{Exchange, Turn};
pub use grant::MappingGrant;
use lifetime::GatewayClock;
pub use lifetime::MappedPorts;
use packet::{Protocol, Request};
use port::Port;
use std::{net::UdpSocket, time::Instant};

/// Only Active is evidence for publication. Keep polling Releasing until
/// a terminal result, even if the original grant becomes available again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MappingStatus {
    /// Checking gateway support or waiting for all requested protocols.
    Pending,
    /// Both the current authorization and gateway replies have been checked.
    Active(MappedPorts),
    /// No longer publishable. At least one deletion still needs inspection.
    Releasing,
    /// Explicit retirement completed.
    Released,
    /// Establishment or renewal failed. All possible mappings were cleared.
    Failed,
    /// A deletion could not be confirmed. Report this to the host and keep
    /// the listener closed. Do not assume the external mapping has expired.
    CleanupFailed,
}

enum Phase {
    Probing(Exchange),
    Granted,
    Retiring,
    Failing,
    Closed(MappingStatus),
}

/// Owns one connected nonblocking UDP socket, one outstanding request and
/// at most two mappings. No background tasks. The host polls with the live
/// listener grant, and calls [Self::revoke] before exit or changing routes.
/// Drop releases the socket after best-effort deletion only.
pub struct NatPmp {
    grant: MappingGrant,
    socket: UdpSocket,
    phase: Phase,
    clock: Option<Instant>,
    gateway_clock: GatewayClock,
    tcp: Port,
    udp: Option<Port>,
}

impl NatPmp {
    fn attached(grant: MappingGrant, socket: UdpSocket) -> Result<Self, DriverError> {
        Ok(Self {
            grant,
            socket,
            phase: Phase::Probing(Exchange::new()),
            clock: None,
            gateway_clock: GatewayClock::default(),
            tcp: Port::New(Request::new(grant, Protocol::Tcp).ok_or(DriverError::Invalid)?),
            udp: Request::new(grant, Protocol::Udp).map(Port::New),
        })
    }

    /// Original immutable authorization, including the inspected interface.
    pub fn grant(&self) -> MappingGrant {
        self.grant
    }

    /// Advance one nonblocking turn. Supply None immediately on lost consent,
    /// listener failure or shutdown. A changed interface, address or port can
    /// only retire this adapter. A fresh authorization needs a fresh adapter.
    /// While renewal is outstanding the last unexpired mapping is still
    /// active. Keep polling when its renewal deadline has passed.
    pub fn check(&mut self, current: Option<MappingGrant>, now: Instant) -> MappingStatus {
        if let Phase::Closed(status) = self.phase {
            return status;
        }
        let previous = self.clock.unwrap_or(now);
        let mut turn = Turn::new(now.max(previous));
        self.clock = Some(turn.now);
        if matches!(self.phase, Phase::Probing(_) | Phase::Granted) {
            if current != Some(self.grant) {
                self.phase = Phase::Retiring;
            } else if now < previous || self.advance(&mut turn).is_err() {
                self.phase = Phase::Failing;
            } else {
                return self.status();
            }
        }
        self.cleanup(&mut turn)
    }

    /// Begin or continue retirement. No later call can send a new grant.
    pub fn revoke(&mut self, now: Instant) -> MappingStatus {
        self.check(None, now)
    }

    fn advance(&mut self, turn: &mut Turn) -> Result<(), ()> {
        if let Phase::Probing(probe) = &mut self.phase {
            if probe.probe(&self.socket, turn)? {
                self.phase = Phase::Granted;
            }
            // The first lease needs its own turn and fresh authorization.
            return Ok(());
        }
        let now = turn.now;
        let mut ports = std::iter::once(&mut self.tcp).chain(&mut self.udp);
        let mut next = None;
        for port in &mut ports {
            if port.active().is_some_and(|leg| now >= leg.expires) {
                return Err(());
            }
            if let Some(priority) = port.priority(now)
                && next.as_ref().is_none_or(|(other, _)| priority < *other)
            {
                next = Some((priority, port));
            }
        }
        if let Some((_, port)) = next {
            port.advance(&self.socket, &mut self.gateway_clock, turn)?;
        }
        Ok(())
    }

    fn status(&self) -> MappingStatus {
        let Some(tcp) = self.tcp.active() else {
            return MappingStatus::Pending;
        };
        let udp = match &self.udp {
            None => None,
            Some(port) => {
                let Some(active) = port.active() else {
                    return MappingStatus::Pending;
                };
                Some(active)
            }
        };
        MappingStatus::Active(MappedPorts::combine(tcp, udp))
    }

    fn cleanup(&mut self, turn: &mut Turn) -> MappingStatus {
        if !self.tcp.release(&self.socket, turn)
            || self
                .udp
                .as_mut()
                .is_some_and(|port| !port.release(&self.socket, turn))
        {
            return MappingStatus::Releasing;
        }
        let status = if matches!(self.tcp, Port::Unconfirmed)
            || matches!(self.udp, Some(Port::Unconfirmed))
        {
            MappingStatus::CleanupFailed
        } else if matches!(self.phase, Phase::Failing) {
            MappingStatus::Failed
        } else {
            MappingStatus::Released
        };
        self.phase = Phase::Closed(status);
        status
    }
}

impl Drop for NatPmp {
    fn drop(&mut self) {
        for port in std::iter::once(&self.tcp).chain(&self.udp) {
            if let Some(request) = port.deletion() {
                let _ = self.socket.send(&request.packet());
            }
        }
    }
}
