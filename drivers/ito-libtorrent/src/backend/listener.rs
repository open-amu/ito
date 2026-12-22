//! A grant is publishable only after the native listener and every requested
//! extension have been observed together. Retirement cannot be reversed.

mod bound;
mod config;
use bound::Bound;
#[cfg(test)]
mod tests;

use super::{
    DriverError, Result,
    local::LocalDiscovery,
    mapping::{MappedPorts, MappingGrant, MappingStatus, NatPmp},
};
pub use config::ListenerConfig;
use ito_domain::{NetworkCapability, NetworkSettings, SourcePrivacy};
use std::{net::SocketAddrV4, time::Instant};

#[derive(Default)]
pub(super) struct Listener(Phase);

#[derive(Default)]
enum Phase {
    #[default]
    Closed,
    Bound(Bound),
    Releasing(NatPmp),
    CleanupFailed,
}

impl Listener {
    pub(super) fn is_closed(&self) -> bool {
        matches!(self.0, Phase::Closed)
    }

    /// Only after physical readback. This joins the group if authorized,
    /// but neither requests a mapping nor advertises the topic.
    pub(super) fn activate(
        &mut self,
        config: &ListenerConfig,
        settings: NetworkSettings,
        privacy: SourcePrivacy,
        topic: [u8; 20],
        endpoint: SocketAddrV4,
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
        endpoint: SocketAddrV4,
        udp: Option<u16>,
        now: Instant,
    ) -> Result<Option<MappedPorts>> {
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
        let (mut gateway, closed) = match std::mem::take(&mut self.0) {
            Phase::Closed => return Ok(()),
            Phase::CleanupFailed => {
                self.0 = Phase::CleanupFailed;
                return Err(DriverError::Native);
            }
            Phase::Releasing(gateway) => (gateway, Ok(())),
            Phase::Bound(bound) => {
                let (gateway, closed) = bound.retire();
                let Some(gateway) = gateway else {
                    return closed;
                };
                (gateway, closed)
            }
        };
        match gateway.revoke(now) {
            MappingStatus::Released | MappingStatus::Failed => closed,
            MappingStatus::Releasing => {
                self.0 = Phase::Releasing(gateway);
                Err(DriverError::Pending)
            }
            MappingStatus::CleanupFailed | MappingStatus::Pending | MappingStatus::Active(_) => {
                self.0 = Phase::CleanupFailed;
                Err(DriverError::Native)
            }
        }
    }
}
