//! A route must agree with the writer's observed families before disclosure.

use super::{NetworkCapabilities, NetworkCapability::*, tracker_families};
use ito_ports::network::{
    PeerFamilies::{self, Dual, Ipv4},
    TrackerProtocol::*,
};

#[test]
fn only_matching_observations_can_reach_a_compatible_tracker() {
    let dual: NetworkCapabilities = [OutboundTcp, Listen, Ipv6].into();
    let single: NetworkCapabilities = [OutboundTcp].into();
    let proxy: NetworkCapabilities = [OutboundTcp, Proxy].into();
    for protocol in [Http, Https, Udp] {
        assert_eq!(tracker_families(dual, protocol, Ipv4), None);
        assert_eq!(tracker_families(single, protocol, Ipv4), Some(Ipv4));
        assert_eq!(
            tracker_families(proxy, protocol, Ipv4),
            (protocol != Udp).then_some(Ipv4)
        );
        for observed in [PeerFamilies::Ipv6, Dual] {
            assert_eq!(tracker_families(single, protocol, observed), None);
            assert_eq!(tracker_families(proxy, protocol, observed), None);
            for denied in [
                NetworkCapabilities::from([Ipv6]),
                [OutboundTcp, Ipv6, Proxy].into(),
                [Listen, Ipv6, Proxy].into(),
            ] {
                assert_eq!(tracker_families(denied, protocol, observed), None);
            }
            assert_eq!(
                tracker_families([OutboundTcp, Ipv6].into(), protocol, observed),
                (observed == Dual).then_some(if protocol == Udp { Ipv4 } else { Dual })
            );
            let expected = match protocol {
                Http | Https => Some(observed),
                Udp => (observed == Dual).then_some(Ipv4),
            };
            assert_eq!(tracker_families(dual, protocol, observed), expected);
        }
    }
}

#[test]
fn only_a_definite_site_failure_permits_private_failover() {
    use ito_ports::network::TrackerError::*;
    for (cause, failed) in [
        (Forbidden, false),
        (Cancelled, false),
        (Invalid, false),
        (KeyUnavailable, false),
        (Busy, false),
        (TrustUnavailable, false),
        (RouteUnavailable, false),
        (Limit, false),
        (Rejected, true),
        (Unavailable, true),
        (ConnectTimeout, true),
        (Timeout, true),
        (Malformed, true),
    ] {
        assert_eq!(super::tracker_failed(cause), failed, "{cause:?}");
    }
}
