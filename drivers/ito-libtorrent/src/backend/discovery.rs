//! An immutable registration opts in to receiving suggestions. Only DHT
//! requires a bound socket and explicit bootstrap nodes.

use super::{DriverError, Libtorrent, ListenerConfig, ManagedWrite, Result, delivery::Mode};
use ito_domain::{AddressScope, NetworkCapabilities, NetworkCapability, SourcePrivacy};
use ito_lt_sys::{DiscoverySession, MAX_DHT_BOOTSTRAP};
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

/// A public transfer may receive PEX alone, or also query one or both DHTs.
/// The registration owns at most 16 bootstrap nodes across both families.
/// Nothing is contacted until a separate grant authorizes that source.
///
/// ```
/// use ito_libtorrent::DiscoveryConfig;
/// assert!(DiscoveryConfig::new("127.0.0.1".parse().unwrap(), &[]).is_err());
/// ```
/// ```compile_fail
/// use ito_libtorrent::DiscoveryConfig;
/// assert!(DiscoveryConfig::new("127.0.0.1".parse().unwrap(), &[]).is_err());
/// let _ = DiscoveryConfig { families: vec![] };
/// ```
pub struct DiscoveryConfig {
    families: Vec<Bootstrap>,
}

struct Bootstrap {
    local: IpAddr,
    nodes: Vec<SocketAddr>,
}

impl DiscoveryConfig {
    /// Receive PEX over existing authorized connections. This registration
    /// creates no DHT sockets and grants no initial connection.
    pub fn peer_exchange() -> Self {
        Self {
            families: Vec::new(),
        }
    }

    /// Register one assigned address and same-family public bootstrap nodes.
    /// Local RFC 1918 and RFC 6598 addresses may bind read-only IPv4 lookups
    /// behind NAT. All destinations must still be public.
    pub fn new(local: IpAddr, nodes: &[SocketAddr]) -> Result<Self> {
        Self::peer_exchange().with_family(local, nodes)
    }

    /// Add a distinct routing table. Never substitute another local address
    /// or silently ignore duplicate or out-of-budget bootstrap entries.
    pub fn with_family(mut self, local: IpAddr, nodes: &[SocketAddr]) -> Result<Self> {
        let used: usize = self.families.iter().map(|family| family.nodes.len()).sum();
        let local_allowed = match local {
            IpAddr::V4(_) => matches!(
                AddressScope::classify(local),
                AddressScope::Global | AddressScope::Private | AddressScope::Shared
            ),
            IpAddr::V6(ip) => {
                ip.to_ipv4_mapped().is_none()
                    && AddressScope::classify(local) == AddressScope::Global
            }
        };
        if nodes.is_empty()
            || nodes.len() > MAX_DHT_BOOTSTRAP - used
            || !local_allowed
            || self
                .families
                .iter()
                .any(|f| f.local.is_ipv6() == local.is_ipv6())
            || nodes.iter().enumerate().any(|(i, peer)| {
                peer.is_ipv6() != local.is_ipv6()
                    || !AddressScope::public_peer(*peer)
                    || nodes[..i].contains(peer)
            })
        {
            return Err(DriverError::Invalid);
        }
        self.families.push(Bootstrap {
            local,
            nodes: nodes.to_vec(),
        });
        Ok(self)
    }

    pub(super) fn capabilities(&self) -> NetworkCapabilities {
        use NetworkCapability::*;
        let base = [OutboundTcp, HttpTracker, HttpsTracker, UdpTracker, Pex];
        base.into_iter()
            .chain((!self.families.is_empty()).then_some(Dht))
            .collect()
    }

    // An IPv6 grant includes the exact listener. Its withdrawal must also
    // retire that DHT, even if IPv4 discovery remains authorized.
    fn enabled(
        &self,
        listener: Option<&ListenerConfig>,
        ipv6: bool,
    ) -> impl Iterator<Item = &Bootstrap> {
        let single_v6 = listener.is_some_and(|l| l.endpoint().is_ipv6());
        let address = listener.and_then(ListenerConfig::ipv6);
        self.families
            .iter()
            .filter(move |family| match family.local {
                IpAddr::V4(_) => !single_v6,
                IpAddr::V6(local) => ipv6 && Some(local) == address,
            })
    }

    pub(super) fn supports(&self, listener: Option<&ListenerConfig>, ipv6: bool) -> bool {
        self.enabled(listener, ipv6).next().is_some()
    }

    pub(super) fn open(
        &self,
        listener: Option<&ListenerConfig>,
        ipv6: bool,
    ) -> Result<Vec<DiscoverySession>> {
        let mut workers = Vec::new();
        for family in self.enabled(listener, ipv6) {
            // Partial acquisition drops the first owner synchronously.
            workers.push(DiscoverySession::new(family.local, &family.nodes, true)?);
        }
        if workers.is_empty() {
            return Err(DriverError::Unauthorized);
        }
        Ok(workers)
    }
}

impl<W: ManagedWrite> Libtorrent<W> {
    /// Opt a verified public tracker worker into additional discovery.
    /// This cannot be used on private, proxy or loopback registrations.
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

    /// All supported public discovery sources. Registration and runtime
    /// checks independently narrow this ceiling before activation.
    pub fn discovery_capabilities() -> NetworkCapabilities {
        use NetworkCapability::*;
        [OutboundTcp, HttpTracker, HttpsTracker, UdpTracker, Dht, Pex].into()
    }
}

#[cfg(test)]
mod tests;
