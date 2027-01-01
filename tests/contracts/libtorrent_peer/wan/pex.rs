//! A tracker introduces a peer with no payload. Only its IPv6 suggestion
//! may start the download, with no DHT registration or public IPv4 bind.

use super::*;
use ito_domain::NetworkCapability::{Dht, HttpTracker, Ipv6, Listen, OutboundTcp, Pex};
use ito_libtorrent::{DiscoveryConfig, ListenerConfig};
use ito_ports::network::NetworkConnections;
use std::net::{Ipv4Addr, UdpSocket};

fn enroll(driver: Libtorrent<WriteHandle>, port: u16) -> Libtorrent<WriteHandle> {
    let local = Ipv4Addr::new(192, 168, 253, 1);
    let index = std::fs::read_to_string("/sys/class/net/lo/ifindex").expect("isolated link");
    let listener = ListenerConfig::new(local, index.trim().parse().expect("index"), port)
        .expect("private IPv4")
        .with_ipv6(peer::LOCAL6)
        .expect("global IPv6");
    driver
        .with_discovery(DiscoveryConfig::peer_exchange())
        .expect("PEX")
        .with_listener(listener)
        .expect("dual listener")
}

pub(super) fn interrupt(cut: &cut::Cut) -> ! {
    let trial = cut.attach(|driver| enroll(driver, cut.port()));
    let policy = apply(
        &trial,
        true,
        [OutboundTcp, HttpTracker, Pex, Listen, Ipv6].into(),
    );
    let grant = cut::action(&trial);
    trial.driver.start_transfer(&trial.task()).expect("start");
    announce(
        &trial,
        &policy,
        ito_ports::network::TrackerProtocol::Http,
        1,
    );
    poll("first PEX introduction", || {
        trial.driver.pump(trial.binding).expect("connect");
        let live = cut::read(&trial, &grant);
        assert!(!live.dht_authorized);
        (live.connections.pex == 1 && live.connections.ipv6 == 1).then_some(())
    });
    cut.hold()
}

#[test]
fn isolated_wan_peer_exchange_requires_no_bootstrap_or_public_ipv4_assignment() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }

    let local = Ipv4Addr::new(192, 168, 253, 1);
    let port = inbound::port();
    let (old, barrier) = Peer::gated_seed6();
    let prior_hint = Peer::introduce6(&old);
    let prior_station = Station::http(&prior_hint);
    let (seed, gate) = Peer::gated_seed6();
    let hint = Peer::introduce6(&seed);
    let station = Station::http(&hint);
    let (storage, task_id) = profile::create(&[&prior_station, &station]);
    cut::kill(&storage, task_id, "pex", port);
    prior_station.check(&prior_hint);
    prior_hint.finish();
    let previous = old.port();
    drop(barrier);
    drop(old);
    let stale = TcpListener::bind((peer::NEAR6, previous)).expect("watch prior PEX suggestion");
    stale.set_nonblocking(true).expect("inspect backlog");
    let trial = profile::restart_route(&storage, task_id, |driver| enroll(driver, port));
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
    let suppliers = || trial.driver.swarm(trial.binding).expect("swarm").pex_peers;
    assert_eq!(suppliers(), 0, "a PEX grant alone cannot supply peers");
    assert_eq!(
        cut::read(&trial, &grant).connections,
        NetworkConnections::default()
    );
    announce(&trial, &policy, station.protocol, 2);

    // The sole tracker candidate has no pieces. Its added6 hint must
    // account for a second, independently authorized connection.
    poll("PEX introduction", || {
        trial.driver.pump(trial.binding).expect("connect");
        let NetworkInspection::Observed(live) = trial.driver.inspect_network(&grant) else {
            panic!("missing PEX proof")
        };
        assert!(live.matches(&grant));
        assert!(live.listening && !live.dht_authorized);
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
    // Only the introducer negotiated ut_pex. The seed learned via PEX
    // is still waiting at the gate before its first handshake.
    assert_eq!(suppliers(), 1);
    assert_eq!(seed.bytes(), 0);
    let authorized = trial.task();
    let listed = trial
        .driver
        .connected_peers(&authorized, Some(&grant))
        .expect("confirmed peer");
    assert_eq!(listed.len(), 1);
    assert!(listed[0].address.is_ipv4() && listed[0].address.port() == hint.port());
    assert_eq!(
        trial.driver.connected_peers(&authorized, None),
        Err(DriverError::Unauthorized)
    );
    let mut foreign = grant.clone();
    foreign.sequence = ito_ports::network::NetworkSequence::new(grant.sequence.get() + 1)
        .expect("future sequence");
    assert_eq!(
        trial.driver.connected_peers(&authorized, Some(&foreign)),
        Err(DriverError::Unauthorized)
    );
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
    assert_eq!(suppliers(), 0, "revoked PEX source remained active");
    assert_eq!(
        trial.driver.connected_peers(&authorized, Some(&grant)),
        Err(DriverError::Unauthorized)
    );
    assert!(UdpSocket::bind((local, port)).is_ok());
    assert!(UdpSocket::bind((peer::LOCAL6, port)).is_ok());
    poll("both peers disconnected", || {
        (hint.disconnected() && seed.disconnected()).then_some(())
    });
    trial.driver.close().expect("close");
    assert_eq!(
        stale.accept().expect_err("stale PEX endpoint").kind(),
        std::io::ErrorKind::WouldBlock
    );
    hint.finish();
    seed.finish();
    eprintln!("ITO_LINK independent_pex=passed");
}
