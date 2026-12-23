//! The transfer listener can narrow a grant to either family. A candidate
//! from a disabled family must not occupy a slot in the shared budget.

use core::net::SocketAddr;

/// Observed or requested peer families. The tracker connection itself has
/// its own transport policy and may use a different address family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerFamilies {
    /// IPv4 only, including an outbound route without listeners.
    Ipv4,
    /// IPv6 only. Do not silently fall back to IPv4.
    Ipv6,
    /// Both families share one roster and connection limit.
    Dual,
}

impl PeerFamilies {
    /// Check only the family. Address scope, origin and authorization are
    /// independent checks and must still be applied before connecting.
    pub fn allows(self, peer: SocketAddr) -> bool {
        match self {
            Self::Ipv4 => peer.is_ipv4(),
            Self::Ipv6 => peer.is_ipv6(),
            Self::Dual => true,
        }
    }
}
