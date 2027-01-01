//! Discovery must not disclose a torrent when the execution cannot
//! use the resulting peers. Multicast also advertises a listening port.

use super::*;

#[test]
fn direct_tcp_allows_ipv6_without_opening_a_listener_or_any_udp_service() {
    let profile = policy([OutboundTcp, Ipv6, Utp, Listen, PortMapping, HttpsTracker].into());
    for (constraints, reason) in
        one_ceiling([OutboundTcp, Ipv6, Utp, PortMapping, HttpsTracker].into())
    {
        let decision = profile.evaluate(constraints);
        assert_eq!(decision.denial(Ipv6), None);
        assert_eq!(decision.denial(Listen), Some(reason));
        assert_eq!(decision.denial(Utp), Some(RequiresListen));
        assert_eq!(decision.denial(PortMapping), Some(RequiresListen));
        assert_eq!(
            decision.settings(),
            settings([OutboundTcp, Ipv6, HttpsTracker].into())
        );
    }
    for (constraints, reason) in one_ceiling([Ipv6].into()) {
        let decision = profile.evaluate(constraints);
        assert_eq!(decision.denial(OutboundTcp), Some(reason));
        assert_eq!(decision.denial(Listen), Some(reason));
        assert_eq!(decision.denial(Ipv6), Some(RequiresListen));
        assert_eq!(decision.settings(), NetworkSettings::CLOSED);
    }
    let direct = settings([OutboundTcp, Ipv6].into());
    let inbound = settings([Listen, Ipv6].into());
    assert_eq!(direct.intersect(inbound), NetworkSettings::CLOSED);
    assert_eq!(direct.intersect(profile.settings()), direct);
    let proxy = policy([OutboundTcp, Proxy, Ipv6].into()).evaluate(context());
    assert_eq!(proxy.settings(), settings([OutboundTcp, Proxy].into()));
    assert_eq!(proxy.denial(Ipv6), Some(RequiresListen));
    assert_eq!(direct.intersect(proxy.settings()), NetworkSettings::CLOSED);
}

#[test]
fn private_inbound_peers_need_site_approval_even_after_metadata_is_verified() {
    let profile = policy([Listen, Ipv6, Utp, PortMapping, HttpsTracker].into());
    let verified = NetworkContext {
        privacy: SourcePrivacy::Private,
        ..context()
    };
    assert_eq!(profile.evaluate(verified).settings(), profile.settings());

    let restricted = profile.evaluate(NetworkContext {
        source: [Ipv6, Utp, PortMapping, HttpsTracker].into(),
        ..verified
    });
    assert_eq!(restricted.settings(), NetworkSettings::CLOSED);
    assert_eq!(restricted.denial(Listen), Some(Source));
    for feature in [Ipv6, Utp, PortMapping] {
        assert_eq!(restricted.denial(feature), Some(RequiresListen));
    }
    assert_eq!(restricted.denial(HttpsTracker), Some(RequiresPeerTransport));
}

#[test]
fn discovery_stops_when_any_ceiling_removes_both_peer_transports() {
    let discovery = [HttpTracker, UdpTracker, HttpsTracker, Dht, Pex];
    let requested = discovery.into_iter().chain([OutboundTcp, Listen]).collect();
    let profile = policy(requested);
    for (constraints, reason) in one_ceiling(discovery.into()) {
        let decision = profile.evaluate(constraints);
        assert_eq!(decision.settings(), NetworkSettings::CLOSED);
        for transport in [OutboundTcp, Listen] {
            assert_eq!(decision.denial(transport), Some(reason));
        }
        for feature in discovery {
            assert_eq!(decision.denial(feature), Some(RequiresPeerTransport));
        }
    }
    for transport in [OutboundTcp, Listen] {
        let active = discovery.into_iter().chain([transport]).collect();
        for (constraints, _) in one_ceiling(active) {
            assert_eq!(profile.evaluate(constraints).settings(), settings(active));
        }
    }
}

#[test]
fn a_listener_lost_to_privacy_or_proxy_restrictions_cannot_support_discovery() {
    let declared = policy([Listen, Dht, HttpTracker].into()).evaluate(NetworkContext {
        privacy: SourcePrivacy::DeclaredPublic,
        ..context()
    });
    assert_eq!(declared.denial(Listen), Some(Privacy));
    assert_eq!(declared.denial(Dht), Some(RequiresPeerTransport));
    assert_eq!(declared.denial(HttpTracker), Some(RequiresPeerTransport));
    assert_eq!(declared.settings(), NetworkSettings::CLOSED);

    let proxied =
        policy([Listen, Proxy, HttpsTracker, Pex, LocalNetwork].into()).evaluate(context());
    assert_eq!(proxied.denial(Listen), Some(ProxyRestriction));
    assert_eq!(proxied.denial(LocalNetwork), Some(ProxyRestriction));
    assert_eq!(proxied.denial(HttpsTracker), Some(RequiresPeerTransport));
    assert_eq!(proxied.denial(Pex), Some(RequiresPeerTransport));
    assert_eq!(proxied.settings(), NetworkSettings::CLOSED);
    assert_eq!(proxied.denial(Proxy), Some(RequiresPeerTransport));
}

#[test]
fn local_discovery_needs_both_an_authorized_network_and_a_listener() {
    let profile = policy([LocalDiscovery, LocalNetwork, Listen, OutboundTcp].into());
    for (missing, denial) in [
        (Listen, RequiresListen),
        (LocalNetwork, RequiresLocalNetwork),
    ] {
        let ceiling = NetworkCapability::ALL
            .into_iter()
            .filter(|&feature| feature != missing)
            .collect();
        for (constraints, reason) in one_ceiling(ceiling) {
            let decision = profile.evaluate(constraints);
            assert_eq!(decision.denial(missing), Some(reason));
            assert_eq!(decision.denial(LocalDiscovery), Some(denial));
            assert_eq!(decision.denial(OutboundTcp), None);
        }
    }
    assert_eq!(profile.evaluate(context()).settings(), profile.settings());
}
