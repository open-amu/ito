//! A damaged or mixed-family reply invalidates the whole native observation.

use super::*;
use core::net::{Ipv4Addr, Ipv6Addr};

const V4: IpAddr = IpAddr::V4(Ipv4Addr::new(12, 0, 0, 1));
const V6: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0x4860, 1, 0, 0, 0, 0, 1));

fn page(ip: IpAddr, count: u32) -> Reply {
    Reply {
        topic: [33; 20],
        count,
        peers: core::array::from_fn(|i| {
            let port = 1024 + u16::try_from(i).expect("page index");
            Endpoint::new(SocketAddr::new(ip, port)).expect("endpoint")
        }),
    }
}

#[test]
fn both_families_accept_exactly_the_budget_and_reject_noncanonical_tails() {
    let count = u32::try_from(MAX_DHT_PEERS).expect("DHT capacity");
    for (ip, other) in [(V4, V6), (V6, V4)] {
        let ipv6 = ip.is_ipv6();
        assert!(page(ip, 0).decode(ipv6).expect("empty").is_none());
        let valid = page(ip, count).decode(ipv6).expect("valid").expect("reply");
        assert_eq!(valid.peers.len(), MAX_DHT_PEERS);
        assert_eq!(valid.peers[0], SocketAddr::new(ip, 1024));
        assert!(matches!(
            page(ip, count + 1).decode(ipv6),
            Err(NativeError::Protocol)
        ));
        for tail in [(ip, 1024), (ip, 1023), (other, 4096)] {
            let mut reply = page(ip, count);
            reply.peers[MAX_DHT_PEERS - 1] = Endpoint::new(tail.into()).expect("test address");
            assert!(matches!(reply.decode(ipv6), Err(NativeError::Protocol)));
        }
    }
}

#[test]
fn a_nonpublic_ipv6_candidate_cannot_be_reinterpreted_as_an_ipv4_peer() {
    for address in [
        "::ffff:12.0.0.1",
        "2002:c00:1::",
        "64:ff9b::c00:1",
        "ff02::1",
        "fe80::1",
        "::1",
    ] {
        let reply = page(address.parse().expect("test IPv6 address"), 1);
        assert!(matches!(reply.decode(true), Err(NativeError::Protocol)));
    }
}
