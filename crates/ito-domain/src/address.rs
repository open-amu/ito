//! A candidate and a fully installed public filter must agree even when an
//! IPv6 endpoint encodes an IPv4 destination. Neither is a connection grant.

mod registry;
#[cfg(test)]
mod tests;

use core::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use registry::{V4, V6};

/// Reachability of a concrete endpoint, independent of transport or consent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddressScope {
    /// A candidate for public routing, subject to all other network policies.
    Global,
    /// Private IPv4 or unique-local IPv6.
    Private,
    /// Carrier-grade shared address space.
    Shared,
    /// An endpoint on the local host.
    Loopback,
    /// An endpoint restricted to the local link.
    LinkLocal,
    /// A group address, never a unicast peer.
    Multicast,
    /// Unspecified, special protocol, unassigned or ambiguous destination.
    Reserved,
    /// An example address reserved for documentation.
    Documentation,
}

impl AddressScope {
    /// Check a numeric public peer before admission to a candidate list.
    /// The caller must still authorize its family, source and live route.
    /// Mapped addresses can silently switch families and scope or flow data
    /// cannot be represented by the protocol's address and port pair.
    pub fn public_peer(peer: SocketAddr) -> bool {
        if let SocketAddr::V6(endpoint) = peer
            && (endpoint.ip().to_ipv4_mapped().is_some()
                || endpoint.scope_id() != 0
                || endpoint.flowinfo() != 0)
        {
            return false;
        }
        peer.port() >= 1024 && Self::classify(peer.ip()) == Self::Global
    }

    /// Classify the actual address after resolution or redirection. The caller
    /// must check again if the endpoint changes. No DNS or socket I/O occurs.
    pub fn classify(address: IpAddr) -> Self {
        match address {
            IpAddr::V4(ip) => Self::ipv4(ip),
            IpAddr::V6(Ipv6Addr::LOCALHOST) => Self::Loopback,
            IpAddr::V6(ip) => {
                // Only mapped addresses describe the same endpoint. A relay
                // or translator never inherits the inner address's scope.
                if let Some(mapped) = ip.to_ipv4_mapped() {
                    return Self::ipv4(mapped);
                }
                V6.iter()
                    .rev()
                    .find_map(|&(base, len, scope)| {
                        let difference = ip.to_bits() ^ Ipv6Addr::from(base).to_bits();
                        (difference.leading_zeros() >= u32::from(len)).then_some(scope)
                    })
                    .unwrap_or(Self::Reserved)
            }
        }
    }

    fn ipv4(ip: Ipv4Addr) -> Self {
        V4.iter()
            .rev()
            .find_map(|&(base, len, scope)| {
                let difference = ip.to_bits() ^ Ipv4Addr::from(base).to_bits();
                (difference.leading_zeros() >= u32::from(len)).then_some(scope)
            })
            .unwrap_or(Self::Reserved)
    }
}

/// One aligned network in the public filter. More specific exceptions follow
/// their parent rule. Build a complete replacement before installing it.
///
/// ```
/// use ito_domain::AddressRule;
/// let rule = AddressRule::public_filter().next().expect("IPv4 default");
/// assert_eq!(rule.prefix_len(), 0);
/// ```
///
/// ```compile_fail
/// use ito_domain::AddressRule;
/// let rule = AddressRule::public_filter().next().expect("IPv4 default");
/// assert_eq!(rule.prefix_len(), 0);
/// let _ = AddressRule { prefix_len: 129, ..rule };
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AddressRule {
    network: IpAddr,
    prefix_len: u8,
    global: bool,
}

impl AddressRule {
    /// Emit both families in last-match-wins order without allocating. A
    /// consumer must discard incomplete output on cancellation or failure.
    /// Known translation and relay ranges stay closed to public traffic.
    pub fn public_filter() -> impl Iterator<Item = Self> {
        let v4 = V4.iter().map(|&(base, prefix_len, scope)| Self {
            network: IpAddr::V4(base.into()),
            prefix_len,
            global: scope == AddressScope::Global,
        });
        let v6 = V6.iter().map(|&(base, prefix_len, scope)| Self {
            network: IpAddr::V6(base.into()),
            prefix_len,
            global: scope == AddressScope::Global,
        });
        let mapped = V4.iter().map(|&(base, len, scope)| Self {
            network: IpAddr::V6(Ipv4Addr::from(base).to_ipv6_mapped()),
            // The IPv4 host bits stay in the low end of the mapped address.
            prefix_len: 128 - (32 - len),
            global: scope == AddressScope::Global,
        });
        v4.chain(v6).chain(mapped)
    }

    /// First address of the network, with every host bit clear.
    pub fn network(self) -> IpAddr {
        self.network
    }

    /// Significant high bits in the address family of this rule.
    pub fn prefix_len(self) -> u8 {
        self.prefix_len
    }

    /// Whether the matching addresses are globally routable, before exceptions.
    pub fn is_global(self) -> bool {
        self.global
    }
}
