//! Duplicate numeric forms must not alias peer or bootstrap authorizations.

use super::*;
use core::net::{Ipv6Addr, SocketAddrV6};

#[test]
fn only_canonical_addresses_survive_a_round_trip() {
    for peer in ["11.22.33.44:0", "[2001:4860::abcd]:65535"] {
        let peer = peer.parse().expect("endpoint");
        let raw = Endpoint::new(peer).expect("encode");
        assert_eq!(raw.decode().expect("decode"), peer);
        assert_eq!(
            Endpoint { port: 65536, ..raw }.decode(),
            Err(NativeError::Protocol)
        );
        assert_eq!(
            Endpoint { family: 5, ..raw }.decode(),
            Err(NativeError::Protocol)
        );
    }
    let mut raw = Endpoint::new("11.22.33.44:4321".parse().expect("endpoint")).expect("encode");
    assert_eq!(raw.address[..4], [11, 22, 33, 44]);
    raw.address[15] = 1;
    assert_eq!(raw.decode(), Err(NativeError::Protocol));
    for (flow, scope) in [(1, 0), (0, 1)] {
        let scoped = SocketAddrV6::new(Ipv6Addr::LOCALHOST, 6881, flow, scope);
        assert!(matches!(
            Endpoint::new(scoped.into()),
            Err(NativeError::Invalid)
        ));
    }
}
