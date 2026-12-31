//! Accept the same public DNS spelling as trackers and validate a complete
//! answer before passing any address to the route probe.

use crate::{MAX_DNS_ANSWERS, Resolver, SourceError};
use ito_domain::AddressScope;
use ito_libtorrent::MAX_DHT_BOOTSTRAP;
use ito_ports::sources::SourceKind;
use std::{
    net::{Ipv4Addr, SocketAddrV4},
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
            // Reuse the tracker's DNS spelling rules for the authority alone.
            if value.len() > 254 + 1 + 5
                || value.contains(['/', '?'])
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
        first: usize,
        active: impl Fn() -> Option<()>,
        resolver: &dyn Resolver,
    ) -> Option<Vec<SocketAddrV4>> {
        let mut nodes = Vec::new();
        for (host, port) in self.0[first..].iter().chain(&self.0[..first]) {
            active()?;
            if let Some(peer) = contact(resolver, host, *port)
                && !nodes.contains(&peer)
            {
                nodes.push(peer);
            }
        }
        Some(nodes)
    }

    pub(super) fn next(&self, first: usize) -> usize {
        (first + 1) % self.0.len()
    }
}

// One representative per contact, only after checking the complete
// answer. A failing name need not block other configured contacts.
fn contact(resolver: &dyn Resolver, host: &str, port: u16) -> Option<SocketAddrV4> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Some(SocketAddrV4::new(ip, port));
    }
    let mut answers = [Ipv4Addr::UNSPECIFIED; MAX_DNS_ANSWERS];
    let count = resolver.lookup(host, &mut answers).ok()?;
    let answers = answers.get(..count)?;
    for &ip in answers {
        AddressScope::public_peer((ip, port).into()).then_some(())?;
    }
    Some(SocketAddrV4::new(*answers.first()?, port))
}
