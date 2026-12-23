//! Check both sides of each classifier transition without opening a socket.

use ito_domain::{AddressRule, AddressScope};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

fn compare(ip: IpAddr) {
    for port in [0, 1, 1023, 1024, 65535] {
        let peer = SocketAddr::new(ip, port);
        assert_eq!(
            ito_lt_sys::tracker_peer_allowed(peer),
            AddressScope::public_peer(peer),
            "routing decision at {peer}"
        );
    }
}

#[test]
fn native_tracker_filter_matches_each_domain_transition_and_port_boundary() {
    for rule in AddressRule::public_filter() {
        let prefix = u32::from(rule.prefix_len());
        match rule.network() {
            IpAddr::V4(ip) => {
                let first = ip.to_bits();
                let last = first | u32::MAX.checked_shr(prefix).unwrap_or_default();
                for raw in [first.saturating_sub(1), first, last, last.saturating_add(1)] {
                    compare(Ipv4Addr::from_bits(raw).into());
                }
            }
            IpAddr::V6(ip) => {
                let first = ip.to_bits();
                let last = first | u128::MAX.checked_shr(prefix).unwrap_or_default();
                for raw in [first.saturating_sub(1), first, last, last.saturating_add(1)] {
                    compare(Ipv6Addr::from_bits(raw).into());
                }
            }
        }
    }
}
