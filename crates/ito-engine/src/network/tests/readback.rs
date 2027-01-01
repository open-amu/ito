//! Reconcile transport, address family and origin as independent counts.
//! A matching settings echo never excuses a forbidden physical resource.

use super::*;
use ito_ports::network::{NetworkConnections, NetworkReadback, NetworkSequence};

fn observation(
    privacy: SourcePrivacy,
    limit: u32,
    deny: Option<NetworkCapability>,
) -> NetworkReadback {
    use NetworkCapability::*;
    let capabilities = NetworkCapability::ALL
        .into_iter()
        .filter(|feature| *feature != Proxy && Some(*feature) != deny)
        .collect();
    with_routes(privacy, limit, capabilities)
}

fn with_routes(
    privacy: SourcePrivacy,
    limit: u32,
    capabilities: NetworkCapabilities,
) -> NetworkReadback {
    use NetworkCapability::*;
    let settings = NetworkSettings::new(
        capabilities,
        NetworkLimits::new(Some(limit), Some(100), Some(100)).expect("budget"),
    )
    .expect("capabilities");
    let policy = plan_configure(history(), &policy(), settings, NetworkConditions::default())
        .expect("configure")
        .expect("changed");
    let task = &live_tasks()[3];
    let action = NetworkAction {
        history: history(),
        binding: binding(),
        sequence: NetworkSequence::new(2).expect("activation"),
        stage: ito_ports::network::NetworkStage::Activate(
            NetworkSequence::new(1).expect("prepare"),
        ),
        revision: task.revision(),
        transfer: Default::default(),
        control_version: task.control_version(),
        policy: policy.next().clone(),
        context: NetworkContext {
            privacy,
            ..context()
        },
    };
    let actual = action.effective().settings();
    let features = actual.capabilities();
    NetworkReadback {
        action,
        actual,
        listening: features.contains(Listen),
        dht_authorized: features.contains(Dht),
        port_mapping: features.contains(PortMapping),
        connections: NetworkConnections::default(),
    }
}

fn all_sources() -> NetworkConnections {
    NetworkConnections {
        tcp_out: 6,
        tcp_in: 1,
        utp_out: 2,
        utp_in: 1,
        ipv4: 8,
        ipv6: 2,
        inbound: 2,
        direct: 1,
        http_tracker: 1,
        https_tracker: 1,
        udp_tracker: 1,
        dht: 1,
        pex: 1,
        local_discovery: 1,
        local_network: 1,
        web_seed: 1,
    }
}

#[test]
fn exact_totals_must_also_obey_each_individual_ceiling() {
    use NetworkCapability::*;
    let mut reply = observation(SourcePrivacy::Public, 10, None);
    reply.connections = all_sources();
    assert!(reply.matches(&reply.action));
    for denied in [
        OutboundTcp,
        Listen,
        Utp,
        Ipv6,
        HttpTracker,
        HttpsTracker,
        UdpTracker,
        Dht,
        Pex,
        LocalDiscovery,
        LocalNetwork,
        WebSeed,
    ] {
        let mut limited = observation(SourcePrivacy::Public, 10, Some(denied));
        assert!(limited.matches(&limited.action));
        limited.connections = all_sources();
        assert!(!limited.matches(&limited.action), "{denied:?}");
    }
    let mut limited = observation(SourcePrivacy::Public, 9, None);
    limited.connections = all_sources();
    assert!(!limited.matches(&limited.action));
}

#[test]
fn a_contradiction_in_any_dimension_denies_the_entire_observation() {
    let mut reply = observation(SourcePrivacy::Public, 16, None);
    reply.connections = all_sources();
    let changes: [fn(&mut NetworkReadback); 11] = [
        |r| r.listening = false,
        |r| r.port_mapping = false,
        |r| r.dht_authorized = false,
        |r| r.connections.ipv4 += 1,
        |r| r.connections.inbound += 1,
        |r| r.connections.direct = 0,
        |r| r.connections.tcp_out = u32::MAX,
        |r| r.connections.utp_in = u32::MAX,
        |r| r.connections.udp_tracker = u32::MAX,
        |r| r.connections.web_seed = u32::MAX,
        |r| r.connections.local_network = u32::MAX,
    ];
    for change in changes {
        let mut inconsistent = reply.clone();
        change(&mut inconsistent);
        assert!(!inconsistent.matches(&reply.action));
    }
}

#[test]
fn a_private_listener_and_a_site_peer_do_not_authorize_an_explicit_direct_candidate() {
    let mut reply = observation(SourcePrivacy::Private, 2, None);
    assert!(reply.listening);
    reply.connections = NetworkConnections {
        tcp_in: 1,
        inbound: 1,
        tcp_out: 1,
        https_tracker: 1,
        ipv6: 2,
        ..Default::default()
    };
    assert!(reply.matches(&reply.action));
    reply.connections.https_tracker = 0;
    reply.connections.direct = 1;
    assert!(!reply.matches(&reply.action));
}

#[test]
fn a_declared_public_magnet_can_use_an_explicit_candidate_before_metadata() {
    let mut reply = observation(SourcePrivacy::DeclaredPublic, 1, None);
    reply.connections = NetworkConnections {
        tcp_out: 1,
        ipv4: 1,
        direct: 1,
        ..Default::default()
    };
    assert!(reply.matches(&reply.action));
}

#[test]
fn a_web_seed_uses_a_slot_without_granting_a_peer_transport() {
    let mut reply = with_routes(
        SourcePrivacy::Public,
        1,
        [NetworkCapability::WebSeed].into(),
    );
    reply.connections = NetworkConnections {
        tcp_out: 1,
        ipv4: 1,
        web_seed: 1,
        ..Default::default()
    };
    assert!(reply.matches(&reply.action));
    reply.connections.web_seed = 0;
    reply.connections.direct = 1;
    assert!(!reply.matches(&reply.action));
}

#[test]
fn an_inbound_local_peer_cannot_survive_a_local_network_withdrawal() {
    let mut reply = observation(
        SourcePrivacy::Public,
        1,
        Some(NetworkCapability::LocalNetwork),
    );
    reply.connections = NetworkConnections {
        tcp_in: 1,
        ipv6: 1,
        inbound: 1,
        local_network: 1,
        ..Default::default()
    };
    assert!(!reply.matches(&reply.action));
}

#[test]
fn a_web_seed_cannot_borrow_a_utp_slot_or_hide_a_second_outbound_peer() {
    let mut reply = observation(SourcePrivacy::Public, 1, None);
    reply.connections = NetworkConnections {
        utp_out: 1,
        ipv4: 1,
        web_seed: 1,
        ..Default::default()
    };
    assert!(!reply.matches(&reply.action));
    reply.connections.tcp_out = 1;
    reply.connections.ipv4 = 2;
    reply.connections.direct = 1;
    assert!(!reply.matches(&reply.action));
}

#[test]
fn a_peer_with_multiple_origins_or_a_local_address_counts_once() {
    let mut reply = observation(SourcePrivacy::Public, 1, None);
    reply.connections = NetworkConnections {
        tcp_out: 1,
        ipv4: 1,
        local_network: 1,
        https_tracker: 1,
        ..Default::default()
    };
    assert!(reply.matches(&reply.action));
    reply.connections.local_network = 2;
    assert!(!reply.matches(&reply.action));
    reply.connections.local_network = 1;
    reply.connections.dht = 1;
    assert!(!reply.matches(&reply.action));
}
