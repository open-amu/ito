//! Check both sides of each classifier transition. There is no outbound
//! socket in this probe, including for addresses that would pass both gates.

use ito_domain::{AddressRule, AddressScope};
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};

#[test]
fn native_tracker_filter_matches_each_domain_ipv4_transition_and_port_boundary() {
    for rule in AddressRule::public_filter() {
        let IpAddr::V4(ip) = rule.network() else {
            continue;
        };
        let first = ip.to_bits();
        let last = first
            | u32::MAX
                .checked_shr(rule.prefix_len().into())
                .unwrap_or_default();
        for raw in [first.saturating_sub(1), first, last, last.saturating_add(1)] {
            let address = Ipv4Addr::from_bits(raw);
            let public = AddressScope::classify(address.into()) == AddressScope::Global;
            for port in [0, 1, 1023, 1024, 65535] {
                let peer = SocketAddrV4::new(address, port);
                assert_eq!(
                    ito_lt_sys::tracker_peer_allowed(peer),
                    public && port >= 1024,
                    "routing decision at {peer}"
                );
            }
        }
    }
}
