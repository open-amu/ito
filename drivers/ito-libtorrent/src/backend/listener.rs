//! A grant is publishable only after the native listener and every requested
//! extension have been observed together. Retirement cannot be reversed.

mod bound;
mod config;
mod slot;
use bound::Bound;
pub(super) use bound::Proof;
pub(super) use slot::ListenerSlot;
#[cfg(test)]
mod tests;

use super::{
    DriverError, Result,
    local::LocalDiscovery,
    mapping::{MappedPorts, MappingGrant, MappingStatus, NatPmp},
};
pub use config::ListenerConfig;
use ito_domain::{NetworkCapability, NetworkSettings, SourcePrivacy};
use std::{
    net::{SocketAddr, SocketAddrV4},
    time::Instant,
};

#[derive(Default)]
pub(super) struct Listener(Phase);

#[derive(Default)]
enum Phase {
    #[default]
    Closed,
    Bound(Bound),
    Releasing(NatPmp, Result<()>),
    Inhibited(Result<GatewayReceipt>),
}

/// Closing the local sockets cannot prove that a router has removed
/// an external port. Only a local pause or writer drain can use either.
#[derive(Clone, Copy)]
pub(super) enum GatewayReceipt {
    Cleared,
    Unconfirmed,
}

impl GatewayReceipt {
    pub(super) fn confirm(self) -> Result<()> {
        match self {
            Self::Cleared => Ok(()),
            Self::Unconfirmed => Err(DriverError::Native),
        }
    }
}

impl Listener {
    pub(super) fn is_closed(&self) -> bool {
        matches!(self.0, Phase::Closed)
    }

    pub(super) fn inhibited(&self) -> bool {
        matches!(self.0, Phase::Inhibited(_))
    }

    /// Only after physical readback. This joins the group if authorized,
    /// but neither requests a mapping nor advertises the topic.
    pub(super) fn activate(
        &mut self,
        config: &ListenerConfig,
        settings: NetworkSettings,
        privacy: SourcePrivacy,
        topic: [u8; 20],
        endpoint: SocketAddr,
        udp: Option<u16>,
    ) -> Result<()> {
        if !self.is_closed() {
            return Err(DriverError::Unauthorized);
        }
        self.0 = Phase::Bound(Bound::open(
            config, settings, privacy, topic, endpoint, udp,
        )?);
        Ok(())
    }

    /// Recheck every resource before reporting a port. Pending is never
    /// a mapping receipt. The owner must continue polling during cleanup.
    pub(super) fn inspect(
        &mut self,
        endpoint: SocketAddr,
        udp: Option<u16>,
        now: Instant,
    ) -> Result<Proof> {
        let Phase::Bound(bound) = &mut self.0 else {
            return Err(DriverError::Unauthorized);
        };
        let result = bound.inspect(endpoint, udp, now);
        if matches!(result, Err(error) if error != DriverError::Pending) {
            let _ = self.revoke(now);
        }
        result
    }

    /// The caller holds a fresh authorization for this exact topic.
    pub(super) fn discover(&mut self, topic: [u8; 20]) -> Result<Vec<SocketAddrV4>> {
        let Phase::Bound(bound) = &mut self.0 else {
            return Err(DriverError::Unauthorized);
        };
        let result = bound.discover(topic);
        if matches!(result, Err(error) if error != DriverError::Pending) {
            let _ = self.revoke(Instant::now());
        }
        result
    }

    /// Stop multicast immediately, even if a previous request might have
    /// installed an external mapping. Continue polling until deletion.
    pub(super) fn revoke(&mut self, now: Instant) -> Result<()> {
        self.retire(now)?.confirm()
    }

    pub(super) fn retire(&mut self, now: Instant) -> Result<GatewayReceipt> {
        let (mut gateway, closed) = match std::mem::take(&mut self.0) {
            Phase::Closed => return Ok(GatewayReceipt::Cleared),
            Phase::Inhibited(receipt) => {
                self.0 = Phase::Inhibited(receipt);
                return receipt;
            }
            Phase::Releasing(gateway, closed) => (gateway, closed),
            Phase::Bound(bound) => {
                let (gateway, closed) = bound.retire();
                let Some(gateway) = gateway else {
                    return self.finish(closed, GatewayReceipt::Cleared);
                };
                (gateway, closed)
            }
        };
        match gateway.revoke(now) {
            MappingStatus::Released | MappingStatus::Failed => {
                self.finish(closed, GatewayReceipt::Cleared)
            }
            MappingStatus::Releasing => {
                self.0 = Phase::Releasing(gateway, closed);
                Err(DriverError::Pending)
            }
            MappingStatus::CleanupFailed => self.finish(closed, GatewayReceipt::Unconfirmed),
            MappingStatus::Pending | MappingStatus::Active(_) => {
                self.finish(Err(DriverError::Native), GatewayReceipt::Unconfirmed)
            }
        }
    }

    fn finish(&mut self, local: Result<()>, gateway: GatewayReceipt) -> Result<GatewayReceipt> {
        let receipt = local.map(|()| gateway);
        if !matches!(receipt, Ok(GatewayReceipt::Cleared)) {
            self.0 = Phase::Inhibited(receipt);
        }
        receipt
    }
}
