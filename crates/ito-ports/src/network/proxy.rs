//! A host-selected, loopback-only SOCKS5 forwarder. A tracker URL can never
//! select a proxy, its address or a different resolver.

use core::net::{Ipv4Addr, SocketAddrV4};

/// Exact proxy socket shared by the tracker client and the peer session.
/// Only an explicitly provisioned unprivileged local listener is allowed.
///
/// ```
/// use ito_ports::network::ProxyEndpoint;
/// let proxy = ProxyEndpoint::new(1080).unwrap();
/// ```
/// ```compile_fail
/// use ito_ports::network::ProxyEndpoint;
/// let proxy = ProxyEndpoint::new(1080).unwrap();
/// let _ = ProxyEndpoint(22);
/// ```
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ProxyEndpoint(u16);

impl ProxyEndpoint {
    /// Pin a local SOCKS5 service without an environment or hostname lookup.
    pub const fn new(port: u16) -> Option<Self> {
        if port < 1024 { None } else { Some(Self(port)) }
    }

    /// The trusted first hop. Destinations behind it still need authorization.
    pub const fn address(self) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_wildcard_or_system_service_can_be_a_proxy() {
        for port in [0, 1, 1023] {
            assert!(ProxyEndpoint::new(port).is_none());
        }
        for port in [1024, 1080, u16::MAX] {
            let actual = ProxyEndpoint::new(port)
                .expect("trusted local endpoint")
                .address();
            assert_eq!(actual, SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
        }
    }
}
