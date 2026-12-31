//! Share one bounded system answer. Only DHT may read an IPv6 address,
//! while the tracker still validates and receives the entire IPv4 set.

use super::{Cache, MAX_DNS_ANSWERS, Reply, Resolver, TrackerError};
use ito_domain::AddressScope;
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Instant,
};

#[derive(Clone)]
pub(super) struct DnsReply {
    ipv4: Vec<Ipv4Addr>,
    // One representative per family per contact, after checking every
    // address in that family and the combined limit before deduplication.
    ipv6: Option<Ipv6Addr>,
    overflow: bool,
}

impl DnsReply {
    pub(super) fn checked(result: impl IntoIterator<Item = SocketAddr>) -> Reply {
        let mut ipv4 = Vec::new();
        let mut ipv6 = None;
        let mut valid4 = true;
        let mut valid6 = true;
        let mut overflow = false;
        for (index, mut address) in result.into_iter().enumerate() {
            overflow |= index >= MAX_DNS_ANSWERS;
            // Name lookup uses port zero. Apply the configured port
            // separately after validation of the address and scope.
            address.set_port(1024);
            let public = AddressScope::public_peer(address);
            match address.ip() {
                IpAddr::V4(ip) => {
                    valid4 &= public && ipv4.len() < MAX_DNS_ANSWERS;
                    if valid4 {
                        ipv4.push(ip);
                    }
                }
                IpAddr::V6(ip) => {
                    valid6 &= public;
                    ipv6.get_or_insert(ip);
                }
            }
        }
        if !valid4 {
            ipv4.clear();
        }
        if !valid6 || overflow {
            ipv6 = None;
        }
        if ipv4.is_empty() && ipv6.is_none() {
            return Err(TrackerError::Unavailable);
        }
        Ok(Self {
            ipv4,
            ipv6,
            overflow,
        })
    }

    pub(super) fn tracker(&self) -> Result<&[Ipv4Addr], TrackerError> {
        if self.ipv4.is_empty() {
            return Err(TrackerError::Unavailable);
        }
        Ok(&self.ipv4)
    }

    pub(super) fn bootstrap(&self, ipv6: bool) -> Option<IpAddr> {
        if self.overflow {
            return None;
        }
        if ipv6 {
            self.ipv6.map(IpAddr::V6)
        } else {
            self.ipv4.first().copied().map(IpAddr::V4)
        }
    }
}

/// A supplied resolver replaces system DNS completely, including on
/// misses. Its contract carries IPv4 only. Numeric IPv6 still works.
#[derive(Clone)]
pub(crate) enum BootstrapDns {
    System(Arc<Cache>),
    Custom(Arc<dyn Resolver>),
}

impl BootstrapDns {
    pub(super) fn address(&self, host: &str, ipv6: bool) -> Option<IpAddr> {
        match self {
            Self::System(cache) => cache.answer(host, Instant::now()).ok()?.bootstrap(ipv6),
            Self::Custom(_) if ipv6 => None,
            Self::Custom(resolver) => {
                let mut answers = [Ipv4Addr::UNSPECIFIED; MAX_DNS_ANSWERS];
                let count = resolver.lookup(host, &mut answers).ok()?;
                let answers = answers.get(..count)?;
                if answers
                    .iter()
                    .any(|ip| AddressScope::classify((*ip).into()) != AddressScope::Global)
                {
                    return None;
                }
                answers.first().copied().map(IpAddr::V4)
            }
        }
    }
}
