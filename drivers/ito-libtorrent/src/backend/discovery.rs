//! Numeric bootstrap is supplied by the host. A registration is inert until
//! a separate, verified public grant permits one discovery socket.

use super::{DriverError, Libtorrent, ManagedWrite, Result, delivery::Mode};
use ito_domain::{AddressScope, NetworkCapabilities, SourcePrivacy};
use ito_lt_sys::{DiscoverySession, MAX_DHT_BOOTSTRAP};
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    sync::Arc,
};

/// Explicit interface and bounded bootstrap for one driver instance.
/// There are no default peers, default interfaces or implicit announcements.
///
/// ```
/// use ito_libtorrent::DiscoveryConfig;
/// assert!(DiscoveryConfig::new("127.0.0.1".parse().unwrap(), &[]).is_err());
/// ```
/// ```compile_fail
/// use ito_libtorrent::DiscoveryConfig;
/// assert!(DiscoveryConfig::new("127.0.0.1".parse().unwrap(), &[]).is_err());
/// let _ = DiscoveryConfig { local: "127.0.0.1".parse().unwrap(), bootstrap: vec![] };
/// ```
pub struct DiscoveryConfig {
    local: Ipv4Addr,
    bootstrap: Vec<SocketAddrV4>,
}

impl DiscoveryConfig {
    /// Require an assigned global address and a complete, duplicate-free
    /// set of 1–16 unprivileged public bootstrap endpoints.
    pub fn new(local: Ipv4Addr, bootstrap: &[SocketAddrV4]) -> Result<Self> {
        if AddressScope::classify(local.into()) != AddressScope::Global
            || !(1..=MAX_DHT_BOOTSTRAP).contains(&bootstrap.len())
            || bootstrap.iter().enumerate().any(|(i, peer)| {
                peer.port() < 1024
                    || AddressScope::classify((*peer.ip()).into()) != AddressScope::Global
                    || bootstrap[..i].contains(peer)
            })
        {
            return Err(DriverError::Invalid);
        }
        Ok(Self {
            local,
            bootstrap: bootstrap.to_vec(),
        })
    }

    pub(super) fn open(&self) -> Result<DiscoverySession> {
        // A transfer without an advertised listener cannot publish a port.
        Ok(DiscoverySession::new(self.local, &self.bootstrap, true)?)
    }
}

impl<W: ManagedWrite> Libtorrent<W> {
    /// Opt a verified public tracker worker into additional discovery.
    /// This cannot be used on private or loopback registrations.
    pub fn with_discovery(mut self, config: DiscoveryConfig) -> Result<Self> {
        if !matches!(self.mode, Mode::Trackers(SourcePrivacy::Public))
            || self.discovery.is_some()
            || self.proxy.is_some()
        {
            return Err(DriverError::Unauthorized);
        }
        self.discovery = Some(Arc::new(config));
        Ok(self)
    }

    /// Registration ceiling. The session policy still authorizes each origin.
    pub fn discovery_capabilities() -> NetworkCapabilities {
        use ito_domain::NetworkCapability::*;
        [OutboundTcp, HttpTracker, HttpsTracker, UdpTracker, Dht, Pex].into()
    }
}
