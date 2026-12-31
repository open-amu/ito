//! One registration can be cloned for all public writers in a profile.
//! Only a live DHT permit may start a socket or use a routing table.

mod service;
pub use service::DhtStatus;
pub(crate) use service::{Permit, Service};

use super::{DriverError, Libtorrent, ListenerConfig, ManagedWrite, Result, delivery::Mode};
use ito_domain::{AddressScope, NetworkCapabilities, NetworkCapability, SourcePrivacy};
use ito_lt_sys::MAX_DHT_BOOTSTRAP;
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
};

/// A public transfer may receive PEX alone, or also query one or both DHTs.
/// The registration owns at most 16 bootstrap nodes across both families.
/// Clones share a service per family. Nothing is contacted until a
/// separate grant authorizes that source. The final withdrawal joins
/// the UDP worker, even if another clone of this configuration exists.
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
#[derive(Clone)]
pub struct DiscoveryConfig {
    families: Vec<Table>,
}

#[derive(Clone)]
struct Table {
    local: Option<IpAddr>,
    nodes: usize,
    service: Service,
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
        let used: usize = self.families.iter().map(|family| family.nodes).sum();
        if nodes.len() > MAX_DHT_BOOTSTRAP - used
            || self
                .families
                .iter()
                .any(|f| f.local.is_some_and(|ip| ip.is_ipv6()) == local.is_ipv6())
        {
            return Err(DriverError::Invalid);
        }
        Self::validate(local, nodes)?;
        let service = Service::default();
        service.replace(Some((local, nodes.to_vec())))?;
        self.families.push(Table {
            local: Some(local),
            nodes: nodes.len(),
            service,
        });
        Ok(self)
    }

    /// Share one IPv4 service while its numeric route is being resolved.
    /// Reserve the full bootstrap budget for later updates.
    pub fn pending_ipv4() -> Self {
        Self {
            families: vec![Table {
                local: None,
                nodes: MAX_DHT_BOOTSTRAP,
                service: Service::default(),
            }],
        }
    }

    /// Current observation across all IPv4 subscribers. None before the
    /// first grant or after the last one, even if a route was supplied.
    /// A shared observation on its own conveys no per-task authority.
    pub fn ipv4_status(&self) -> Option<DhtStatus> {
        self.families
            .iter()
            .find(|table| !table.local.is_some_and(|address| address.is_ipv6()))
            .and_then(|table| table.service.status())
    }

    /// Install or withdraw a numeric route on all clones of [Self::pending_ipv4].
    /// A missing route retires the UDP worker but keeps permits and TCP peers.
    pub fn update_ipv4(&self, route: Option<(Ipv4Addr, &[SocketAddrV4])>) -> Result<()> {
        let [table] = self.families.as_slice() else {
            return Err(DriverError::Invalid);
        };
        if table.local.is_some() {
            return Err(DriverError::Invalid);
        }
        let endpoint = if let Some((local, nodes)) = route {
            if nodes.len() > MAX_DHT_BOOTSTRAP {
                return Err(DriverError::Invalid);
            }
            let nodes: Vec<_> = nodes.iter().copied().map(SocketAddr::V4).collect();
            Self::validate(local.into(), &nodes)?;
            Some((local.into(), nodes))
        } else {
            None
        };
        table.service.replace(endpoint)
    }

    fn validate(local: IpAddr, nodes: &[SocketAddr]) -> Result<()> {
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
            || nodes.len() > MAX_DHT_BOOTSTRAP
            || !local_allowed
            || nodes.iter().enumerate().any(|(i, peer)| {
                peer.is_ipv6() != local.is_ipv6()
                    || !AddressScope::public_peer(*peer)
                    || nodes[..i].contains(peer)
            })
        {
            return Err(DriverError::Invalid);
        }
        Ok(())
    }

    pub(super) fn capabilities(&self) -> NetworkCapabilities {
        use NetworkCapability::*;
        let base = [
            OutboundTcp,
            Ipv6,
            HttpTracker,
            HttpsTracker,
            UdpTracker,
            Pex,
        ];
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
    ) -> impl Iterator<Item = &Table> {
        let single_v6 = listener.is_some_and(|l| l.endpoint().is_ipv6());
        let address = listener.and_then(ListenerConfig::ipv6);
        self.families
            .iter()
            .filter(move |family| match family.local {
                None | Some(IpAddr::V4(_)) => !single_v6,
                Some(IpAddr::V6(local)) => ipv6 && Some(local) == address,
            })
    }

    pub(super) fn supports(&self, listener: Option<&ListenerConfig>, ipv6: bool) -> bool {
        self.enabled(listener, ipv6).next().is_some()
    }

    pub(super) fn open(
        &self,
        listener: Option<&ListenerConfig>,
        ipv6: bool,
        topic: [u8; 20],
    ) -> Result<Vec<Permit>> {
        let mut workers = Vec::new();
        for family in self.enabled(listener, ipv6) {
            match family.service.acquire(topic) {
                Ok(permit) => workers.push(permit),
                Err(error) => {
                    for permit in workers {
                        permit.close()?;
                    }
                    return Err(error);
                }
            }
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
            || !self.registering()?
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
        [
            OutboundTcp,
            Ipv6,
            HttpTracker,
            HttpsTracker,
            UdpTracker,
            Dht,
            Pex,
        ]
        .into()
    }
}

#[cfg(test)]
mod tests;
