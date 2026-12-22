//! A tracker introduces a peer with no payload. Only its IPv6 suggestion
//! may start the download, with no DHT registration or public IPv4 bind.

use super::*;
use ito_domain::NetworkCapability::{Dht, HttpTracker, Ipv6, Listen, OutboundTcp, Pex};
use ito_libtorrent::{DiscoveryConfig, ListenerConfig};
use ito_ports::network::NetworkConnections;
use std::net::{Ipv4Addr, UdpSocket};

#[test]
fn isolated_wan_peer_exchange_requires_no_bootstrap_or_public_ipv4_assignment() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }

    let local = Ipv4Addr::new(192, 168, 253, 1);
    let index = std::fs::read_to_string("/sys/class/net/lo/ifindex").expect("isolated link");
    let port = inbound::port();
    let listener = ListenerConfig::new(local, index.trim().parse().expect("index"), port)
        .expect("private IPv4")
        .with_ipv6(peer::LOCAL6)
        .expect("global IPv6");
    let (seed, gate) = Peer::gated_seed6();
    let hint = Peer::introduce6(&seed);
    let station = Station::http(&hint);
    let (storage, id) = profile::create(&[&station]);
    let trial = profile::attach_with(
        &storage.database.path(),
        storage._workspace.path(),
        id,
        |d| {
            d.with_discovery(DiscoveryConfig::peer_exchange())
                .expect("PEX")
                .with_listener(listener)
                .expect("dual listener")
        },
    );
    let caps = trial.driver.network_capabilities().expect("ceiling");
    assert!(caps.contains(Pex) && !caps.contains(Dht));
    let requested = [OutboundTcp, HttpTracker, Pex, Listen, Ipv6].into();
    let policy = apply(&trial, true, requested);
    let action = || {
        trial
            .host
            .store
            .network_status(trial.host.history, trial.binding)
            .expect("status")
            .latest
            .expect("applied action")
            .action
    };
    let grant = action();
    trial.driver.start_transfer(&trial.task()).expect("start");
    announce(&trial, &policy, station.protocol, 1);

    // The sole tracker candidate has no pieces. Its added6 hint must
    // account for a second, independently authorized connection.
    poll("PEX introduction", || {
        trial.driver.pump(trial.binding).expect("connect");
        let NetworkInspection::Observed(live) = trial.driver.inspect_network(&grant) else {
            panic!("missing PEX proof")
        };
        assert!(live.matches(&grant));
        assert!(live.listening && !live.dht_running);
        if live.connections.pex == 0 {
            assert!(
                !hint.disconnected(),
                "the introducer exited before peer exchange"
            );
            return None;
        }
        assert_eq!(
            live.connections,
            NetworkConnections {
                tcp_out: 2,
                http_tracker: 1,
                pex: 1,
                ipv4: 1,
                ipv6: 1,
                ..NetworkConnections::default()
            }
        );
        Some(())
    });
    station.check(&hint);
    assert_eq!(seed.bytes(), 0);
    gate.send(()).expect("release seed");
    transfer::wait_for_pieces(&trial, 0..16);
    let expected = peer::payload();
    assert_eq!(seed.bytes(), expected.len());
    assert_eq!(hint.bytes(), 0);
    let path = &layout::payloads(&trial.directory, 1)[0];
    assert_eq!(std::fs::read(path).expect("download"), expected);

    apply(&trial, false, requested);
    let withdrawn = action();
    assert!(withdrawn.sequence > grant.sequence);
    let NetworkInspection::Observed(closed) = trial.driver.inspect_network(&withdrawn) else {
        panic!("missing withdrawal proof")
    };
    assert!(closed.matches(&withdrawn));
    assert_eq!(closed.actual, NetworkSettings::CLOSED);
    assert_eq!(closed.connections, NetworkConnections::default());
    assert!(UdpSocket::bind((local, port)).is_ok());
    assert!(UdpSocket::bind((peer::LOCAL6, port)).is_ok());
    poll("both peers disconnected", || {
        (hint.disconnected() && seed.disconnected()).then_some(())
    });
    trial.driver.close().expect("close");
    hint.finish();
    seed.finish();
    eprintln!("ITO_LINK independent_pex=passed");
}
