//! During rollout a feature needs a single surviving transport. Common
//! feature names cannot bridge incompatible proxy or transport paths.

use super::*;
use NetworkCapability::*;

#[test]
fn pending_changes_keep_the_lowest_limit_in_each_direction() {
    let left = settings([OutboundTcp, HttpTracker].into());
    let right = NetworkSettings::new(
        [OutboundTcp, HttpsTracker].into(),
        NetworkLimits::new(Some(9), Some(50), Some(1000)).expect("bounded"),
    )
    .expect("active");
    let common = left.intersect(right);
    assert_eq!(common, right.intersect(left));
    assert_eq!(common.capabilities(), [OutboundTcp].into());
    assert_eq!(
        common.limits(),
        NetworkLimits::new(Some(8), Some(50), Some(500))
    );
    for incompatible in [
        NetworkSettings::CLOSED,
        settings([HttpsTracker].into()),
        settings([Proxy, OutboundTcp, HttpTracker].into()),
    ] {
        assert_eq!(left.intersect(incompatible), NetworkSettings::CLOSED);
        assert_eq!(incompatible.intersect(left), NetworkSettings::CLOSED);
    }
}

#[test]
fn two_independent_routes_cannot_keep_discovery_without_a_shared_transport() {
    let shared = [
        HttpTracker,
        UdpTracker,
        HttpsTracker,
        Dht,
        Pex,
        PeerEncryption,
        WebSeed,
    ];
    let tcp = settings(shared.into_iter().chain([OutboundTcp]).collect());
    let utp = settings(shared.into_iter().chain([Utp, Listen]).collect());
    assert_eq!(tcp.intersect(utp), settings([WebSeed].into()));
    assert_eq!(utp.intersect(tcp), settings([WebSeed].into()));
}

#[test]
fn all_requested_sets_only_narrow_and_explain_every_omitted_feature() {
    for bits in 0..=32767 {
        let requested = NetworkCapabilities::from_bits(bits).expect("known mask");
        assert_eq!(requested.bits(), bits);
        let profile = policy(requested);
        let effective = profile.evaluate(context());
        let historical = profile.evaluate_historical(context());
        let enabled = effective.settings();
        let granted = enabled.capabilities();
        assert_eq!(granted.bits() & !bits, 0);
        assert_eq!(
            enabled.limits().is_none(),
            granted == NetworkCapabilities::NONE
        );
        assert_eq!(enabled.intersect(enabled), enabled);
        for feature in NetworkCapability::ALL {
            let previous = if feature == Ipv6 && granted.contains(Ipv6) && !granted.contains(Listen)
            {
                Some(NetworkDenial::RequiresListen)
            } else {
                effective.denial(feature)
            };
            assert_eq!(historical.denial(feature), previous);
            assert_eq!(
                effective.denial(feature).is_none(),
                granted.contains(feature)
            );
            if !requested.contains(feature) {
                assert_eq!(effective.denial(feature), Some(NetworkDenial::NotRequested));
            }
        }
        if granted.contains(Proxy) {
            assert!(granted.contains(OutboundTcp) || granted.contains(WebSeed));
            assert!(!granted.contains(Listen) && !granted.contains(UdpTracker));
            assert!(!granted.contains(LocalDiscovery) && !granted.contains(Dht));
            assert!(!granted.contains(LocalNetwork));
        }
        if granted.contains(Utp) || granted.contains(PortMapping) {
            assert!(granted.contains(Listen));
        }
        if granted.contains(Ipv6) {
            assert!(granted.contains(Listen) || granted.contains(OutboundTcp));
            assert!(!granted.contains(Proxy));
        }
        if granted.contains(LocalDiscovery) {
            assert!(granted.contains(LocalNetwork) && granted.contains(Listen));
        }
        if !granted.contains(OutboundTcp) && !granted.contains(Listen) {
            for feature in [
                HttpTracker,
                UdpTracker,
                HttpsTracker,
                Dht,
                Pex,
                PeerEncryption,
            ] {
                assert!(!granted.contains(feature));
            }
        }

        // A deterministic permutation exercises partial overlaps and both
        // directions of proxy changes without a random-number dependency.
        let other = NetworkCapabilities::from_bits((bits ^ 0x5295).reverse_bits() >> 17)
            .expect("permuted mask");
        let alternate = policy(other).evaluate(context()).settings();
        let common = enabled.intersect(alternate);
        assert_eq!(common, alternate.intersect(enabled));
        assert_eq!(common.intersect(enabled), common);
        assert_eq!(common.intersect(alternate), common);
        if requested.contains(Proxy) != other.contains(Proxy) {
            assert_eq!(common, NetworkSettings::CLOSED);
        }
    }
}

#[test]
fn losing_the_last_proxied_route_releases_the_budget_during_rollout() {
    let peers = settings([Proxy, OutboundTcp].into());
    let web = settings([Proxy, WebSeed].into());
    assert_eq!(peers.intersect(web), NetworkSettings::CLOSED);
    assert_eq!(web.intersect(peers), NetworkSettings::CLOSED);
    assert_eq!(web.intersect(web), web);
    assert_eq!(peers.intersect(peers), peers);
}
