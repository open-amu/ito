//! Host intent cannot override restrictive evidence. Every withheld
//! capability has a reason that survives independent re-evaluation.

mod discovery;

use super::*;
use NetworkCapability::*;
use NetworkDenial::*;

fn one_ceiling(mask: NetworkCapabilities) -> [(NetworkContext, NetworkDenial); 5] {
    let baseline = context();
    [
        (
            NetworkContext {
                build: mask,
                ..baseline
            },
            Build,
        ),
        (
            NetworkContext {
                driver: mask,
                ..baseline
            },
            Driver,
        ),
        (
            NetworkContext {
                probe: mask,
                ..baseline
            },
            Probe,
        ),
        (
            NetworkContext {
                source: mask,
                ..baseline
            },
            Source,
        ),
        (
            NetworkContext {
                user: mask,
                ..baseline
            },
            User,
        ),
    ]
}

#[test]
fn a_web_seed_keeps_its_own_transport_when_the_peer_route_is_lost() {
    let policy = policy([OutboundTcp, HttpsTracker, WebSeed].into());
    for (constraints, reason) in one_ceiling([HttpsTracker, WebSeed].into()) {
        let effective = policy.evaluate(constraints);
        assert_eq!(effective.network_version(), policy.network_version());
        assert_eq!(effective.settings(), settings([WebSeed].into()));
        assert_eq!(effective.denial(OutboundTcp), Some(reason));
        assert_eq!(effective.denial(HttpsTracker), Some(RequiresPeerTransport));
        assert_eq!(effective.denial(WebSeed), None);
        assert_eq!(effective.denial(Dht), Some(NotRequested));
        assert_eq!(policy.evaluate(constraints), effective);
    }
    for (constraints, reason) in [
        (
            NetworkContext {
                source: NetworkCapabilities::NONE,
                ..context()
            },
            Source,
        ),
        (
            NetworkContext {
                output_authorized: false,
                ..context()
            },
            Output,
        ),
    ] {
        let effective = policy.evaluate(constraints);
        assert_eq!(effective.settings(), NetworkSettings::CLOSED);
        assert_eq!(effective.denial(OutboundTcp), Some(reason));
        assert_eq!(effective.denial(HttpsTracker), Some(reason));
        assert_eq!(effective.denial(WebSeed), Some(reason));
    }
}

#[test]
fn lifting_one_condition_cannot_open_a_network_while_another_still_applies() {
    let baseline = policy([OutboundTcp, HttpTracker].into());
    let mut current = baseline.clone();
    for mask in 0..16u64 {
        let conditions = NetworkConditions {
            metered: mask & 1 != 0,
            low_battery: mask & 2 != 0,
            paused: mask & 4 != 0,
            switching: mask & 8 != 0,
        };
        let reason = match mask {
            0 => None,
            1 => Some(Metered),
            2..4 => Some(LowBattery),
            4..8 => Some(Paused),
            8..16 => Some(Switching),
            _ => None,
        };
        let next = current
            .configure(baseline.settings(), conditions)
            .expect("condition update");
        assert_eq!(next.is_some(), mask != 0);
        current = next.unwrap_or(current);
        let effective = current.evaluate(context());
        assert_eq!(effective.network_version().get(), 2 + mask);
        assert_eq!(effective.denial(OutboundTcp), reason);
        assert_eq!(effective.denial(HttpTracker), reason);
        assert_eq!(effective.denial(Dht), Some(NotRequested));
        assert_eq!(
            effective.settings(),
            if mask == 0 {
                baseline.settings()
            } else {
                NetworkSettings::CLOSED
            }
        );
    }
    let clear = current
        .configure(current.settings(), NetworkConditions::default())
        .expect("clear all")
        .expect("change");
    assert_eq!(clear.evaluate(context()).settings(), baseline.settings());
    assert!(clear.network_version() > current.network_version());
}

#[test]
fn verified_metadata_permits_listening_but_private_sources_retain_site_only_discovery() {
    let profile = policy(
        [
            OutboundTcp,
            HttpTracker,
            HttpsTracker,
            UdpTracker,
            Listen,
            Utp,
            PortMapping,
            Dht,
            Pex,
            WebSeed,
            LocalNetwork,
            LocalDiscovery,
            Ipv6,
            PeerEncryption,
        ]
        .into(),
    );
    for (privacy, verified, dht) in [
        (SourcePrivacy::Private, true, false),
        (SourcePrivacy::Unknown, false, false),
        (SourcePrivacy::DeclaredPublic, false, true),
        (SourcePrivacy::Public, true, true),
    ] {
        let effective = profile.evaluate(NetworkContext {
            privacy,
            ..context()
        });
        for feature in [
            OutboundTcp,
            HttpTracker,
            HttpsTracker,
            UdpTracker,
            PeerEncryption,
        ] {
            assert_eq!(effective.denial(feature), None);
        }
        let restricted = privacy != SourcePrivacy::Public;
        for feature in [Pex, WebSeed, LocalDiscovery] {
            assert_eq!(effective.denial(feature), restricted.then_some(Privacy));
        }
        assert_eq!(effective.denial(Listen), (!verified).then_some(Privacy));
        assert_eq!(effective.denial(Ipv6), None);
        for feature in [PortMapping, Utp] {
            assert_eq!(
                effective.denial(feature),
                (!verified).then_some(RequiresListen)
            );
        }
        assert_eq!(effective.denial(Dht), (!dht).then_some(Privacy));
    }
}

#[test]
fn an_unavailable_proxy_cannot_fall_back_to_a_direct_connection() {
    let profile = policy(NetworkCapabilities::ALL);
    let direct = [OutboundTcp, HttpsTracker].into();
    for (constraints, _) in one_ceiling(direct) {
        let effective = profile.evaluate(constraints);
        assert_eq!(effective.settings(), NetworkSettings::CLOSED);
        for feature in NetworkCapability::ALL {
            assert_eq!(effective.denial(feature), Some(ProxyUnavailable));
        }
    }
    let effective = profile.evaluate(context());
    for feature in [
        Proxy,
        OutboundTcp,
        HttpTracker,
        HttpsTracker,
        PeerEncryption,
    ] {
        assert_eq!(effective.denial(feature), None);
    }
    for feature in [
        Listen,
        PortMapping,
        LocalDiscovery,
        LocalNetwork,
        Dht,
        Utp,
        UdpTracker,
    ] {
        assert_eq!(effective.denial(feature), Some(ProxyRestriction));
    }
    assert_eq!(effective.denial(Ipv6), Some(RequiresListen));
}

#[test]
fn each_transport_or_discovery_feature_loses_its_missing_prerequisites() {
    let profile = policy([Utp, PortMapping, LocalDiscovery, Ipv6, Pex, PeerEncryption].into());
    let effective = profile.evaluate(context());
    assert_eq!(effective.settings(), NetworkSettings::CLOSED);
    for feature in [Utp, PortMapping, Ipv6] {
        assert_eq!(effective.denial(feature), Some(RequiresListen));
    }
    assert_eq!(effective.denial(LocalDiscovery), Some(RequiresLocalNetwork));
    assert_eq!(effective.denial(Pex), Some(RequiresPeerTransport));
    assert_eq!(
        effective.denial(PeerEncryption),
        Some(RequiresPeerTransport)
    );
}
