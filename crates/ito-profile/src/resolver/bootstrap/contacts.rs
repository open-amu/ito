//! Accept the same public DNS spelling as trackers and validate a complete
//! answer before passing any address to the route probe.

use crate::{SourceError, resolver::BootstrapDns};
use ito_domain::AddressScope;
use ito_libtorrent::MAX_DHT_BOOTSTRAP;
use ito_ports::sources::SourceKind;
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
};

/// Options replace the defaults with up to sixteen distinct contacts.
#[derive(Clone)]
pub(crate) struct Bootstrap(Arc<[(String, u16)]>);

impl Default for Bootstrap {
    fn default() -> Self {
        Self(Arc::from([
            ("dht.libtorrent.org".into(), 25401),
            ("router.bittorrent.com".into(), 6881),
        ]))
    }
}

impl Bootstrap {
    pub(crate) fn new(input: &[&str]) -> Result<Self, SourceError> {
        if input.is_empty() {
            return Err(SourceError::Invalid);
        }
        if input.len() > MAX_DHT_BOOTSTRAP {
            return Err(SourceError::Limit);
        }
        let mut nodes = Vec::with_capacity(input.len());
        for &value in input {
            if value.len() > 254 + 1 + 5 {
                return Err(SourceError::Invalid);
            }
            if value.starts_with('[') {
                let peer = value
                    .parse::<SocketAddr>()
                    .map_err(|_| SourceError::Invalid)?;
                let node = (peer.ip().to_string(), peer.port());
                if value.contains('%') || !AddressScope::public_peer(peer) || nodes.contains(&node)
                {
                    return Err(SourceError::Invalid);
                }
                nodes.push(node);
                continue;
            }
            // Reuse the tracker's DNS spelling rules for the authority alone.
            if value.contains(['/', '?'])
                || !SourceKind::Tracker.accepts_endpoint(&format!("udp://{value}"))
            {
                return Err(SourceError::Invalid);
            }
            let (host, port) = value.split_once(':').ok_or(SourceError::Invalid)?;
            let port = port.parse::<u16>().map_err(|_| SourceError::Invalid)?;
            let host = host.trim_end_matches('.').to_ascii_lowercase();
            let valid = match host.parse::<Ipv4Addr>() {
                Ok(ip) => AddressScope::public_peer((ip, port).into()),
                Err(_) => host
                    .rsplit_once('.')
                    .is_some_and(|(_, suffix)| !matches!(suffix, "local" | "localhost" | "onion")),
            };
            let node = (host, port);
            if !valid || port < 1024 || nodes.contains(&node) {
                return Err(SourceError::Invalid);
            }
            nodes.push(node);
        }
        Ok(Self(nodes.into()))
    }

    // Only one bootstrap name can occupy a system DNS worker. Rotate
    // the first name on each retry so a failing pair cannot starve later names.
    pub(super) fn contacts(
        &self,
        ipv6: bool,
        first: usize,
        active: impl Fn() -> Option<()>,
        resolver: &BootstrapDns,
    ) -> Option<Vec<SocketAddr>> {
        let mut nodes = Vec::new();
        for (host, port) in self.0[first..].iter().chain(&self.0[..first]) {
            active()?;
            let address = match host.parse::<IpAddr>() {
                Ok(ip) => Some(ip),
                Err(_) => resolver.address(host, ipv6),
            };
            let Some(ip) = address.filter(|ip| ip.is_ipv6() == ipv6) else {
                continue;
            };
            let peer = SocketAddr::new(ip, *port);
            if !nodes.contains(&peer) {
                nodes.push(peer);
            }
        }
        Some(nodes)
    }

    pub(super) fn count(&self, ipv6: bool, resolver: &BootstrapDns) -> usize {
        self.0
            .iter()
            .filter(|(host, _)| match host.parse::<IpAddr>() {
                Ok(ip) => ip.is_ipv6() == ipv6,
                Err(_) => !ipv6 || matches!(resolver, BootstrapDns::System(_)),
            })
            .count()
    }

    // Dividing by the currently resolved names would restart a healthy
    // table every time the other family lost an address. Reserve at most
    // half for it and never reserve slots it cannot possibly use.
    pub(super) fn limit(&self, ipv6: bool, resolver: &BootstrapDns) -> usize {
        let other = self.count(!ipv6, resolver);
        MAX_DHT_BOOTSTRAP - other.min(MAX_DHT_BOOTSTRAP / 2)
    }

    pub(super) fn next(&self, first: usize) -> usize {
        (first + 1) % self.0.len()
    }
}
