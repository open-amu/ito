//! The IPv4 station hands out just one IPv6 peer. Hold its first handshake
//! until both the physical readback and the kernel agree on the route.

use super::*;
use crate::wan::{
    managed::{WAIT, add, client, file, options, outbound, ready},
    tls::Dns,
};
use ito_ports::network::PeerFamilies;
use ito_profile::{Activity, ManagedProfile, NetworkDenial, ReadStatus, ShutdownState};
use std::sync::{Arc, atomic::Ordering};

#[test]
fn isolated_wan_outbound_ipv6_without_a_listener_can_download_and_withdraw_live_peers() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    driver();
    managed();
    eprintln!("ITO_LINK outbound_ipv6=passed");
}

fn driver() {
    let (seed, gate) = Peer::gated_seed6();
    let station = Station::http_peers6(&seed);
    let (storage, task) = profile::create(&[&station]);
    let trial = profile::attach(&storage.database.path(), storage._workspace.path(), task);
    let caps = [Ipv6, OutboundTcp, HttpTracker].into();
    let policy = apply(&trial, true, caps);
    let grant = cut::action(&trial);
    trial
        .driver
        .start_transfer(&trial.task())
        .expect("transfer");
    let selection = trial.task().confirmed_selection().expect("selection");
    let identity = trial
        .driver
        .tracker_identity(&grant, selection)
        .expect("identity");
    assert_eq!(identity.port, None);
    assert_eq!(identity.families, PeerFamilies::Dual);
    assert!(identity.proxy.is_none());
    announce(&trial, &policy, station.protocol, 1);
    poll("outbound IPv6 without a listener", || {
        trial.driver.pump(trial.binding).expect("connect");
        let live = cut::read(&trial, &grant);
        assert!(!live.listening && !live.port_mapping && !live.dht_authorized);
        if live.connections == NetworkConnections::default() {
            return None;
        }
        assert_eq!(
            live.connections,
            NetworkConnections {
                tcp_out: 1,
                http_tracker: 1,
                ipv6: 1,
                ..NetworkConnections::default()
            }
        );
        only_connection(&seed).then_some(())
    });
    station.announced();
    assert_eq!(seed.bytes(), 0);

    // Remove just the address family. An old offer must not reopen the
    // connection even though TCP and the tracker remain authorized.
    let reduced = [OutboundTcp, HttpTracker].into();
    apply(&trial, true, reduced);
    let current = cut::action(&trial);
    assert!(current.sequence > grant.sequence);
    let live = cut::read(&trial, &current);
    assert_eq!(live.actual.capabilities(), reduced);
    assert_eq!(live.connections, NetworkConnections::default());
    let candidate = (peer::NEAR6, seed.port()).into();
    for token in [&grant, &current] {
        assert_eq!(
            trial.driver.connect_peers(
                token,
                selection,
                ito_ports::network::TrackerProtocol::Http,
                &[candidate],
            ),
            Err(TrackerError::Forbidden)
        );
    }
    poll("IPv6 disconnected before peer release", || {
        (!connected(&seed)).then_some(())
    });
    drop(gate);
    poll("cancelled handshake", || seed.disconnected().then_some(()));
    assert!(seed.peer_id().is_none());
    assert_eq!(seed.bytes(), 0);
    drop(seed);
    apply(&trial, false, reduced);
    let closed = cut::action(&trial);
    assert!(closed.sequence > current.sequence);
    let readback = cut::read(&trial, &closed);
    assert_eq!(readback.actual, NetworkSettings::CLOSED);
    assert_eq!(readback.connections, NetworkConnections::default());
    trial.driver.close().expect("close");
}

fn managed() {
    let _slot = slots::Slot::acquire();
    let (seed, gate) = Peer::gated_seed6();
    let station = Station::http_peers6(&seed);
    let before = outbound();
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let dns = Arc::new(Dns::default());
    let host = ManagedProfile::create(options(&db, &root).resolver(dns.clone())).expect("profile");
    let app = client(&host);
    let url = &station.url;
    let mut bytes = format!("d8:announce{}:{url}", url.len()).into_bytes();
    bytes.extend_from_slice(&peer::metainfo()[1..]);
    let added = add(&app, &bytes);
    ready(&app, added);
    assert_eq!(outbound(), before);
    let settings = NetworkSettings::new(
        [OutboundTcp, Ipv6, HttpTracker].into(),
        NetworkLimits::new(Some(16), Some(2_000_000), Some(1_000_000)).expect("rates"),
    )
    .expect("no listener");
    let grant = host
        .configure_network(settings, Default::default())
        .expect("confirm");
    poll("IPv6 allowed and no passive transport", || {
        let view = app.task_view(added.task).expect("task");
        let network = view.status.network?;
        if network.network_version() != grant.policy().network_version() || !only_connection(&seed)
        {
            return None;
        }
        assert_eq!(network.settings(), settings);
        assert_eq!(network.denial(Ipv6), None);
        assert_eq!(network.denial(Listen), Some(NetworkDenial::NotRequested));
        Some(())
    });
    assert_eq!(seed.bytes(), 0);
    gate.send(()).expect("release seed");
    poll("verified IPv6 download", || {
        let view = app.task_view(added.task).expect("task");
        assert_eq!(view.record.control_version, added.control_version);
        (view.record.completion()?.all_verified() && view.status.activity == Activity::Idle)
            .then_some(())
    });
    station.check(&seed);
    let reader = app.open_reader(added.task, file(), WAIT).expect("complete");
    let expected = peer::payload();
    let mut bytes = vec![0; expected.len()];
    assert_eq!(reader.read_at(0, &mut bytes, WAIT), Ok(ReadStatus::Ready));
    assert_eq!(bytes, expected);
    reader.cancel();
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(seed.finish(), expected.len());
    assert_eq!(dns.0.load(Ordering::Acquire), 0);
}

// The isolated runner serializes WAN cases. Both one-shot listeners have
// been dropped by the time the peer is waiting at the handshake barrier.
fn only_connection(seed: &Peer) -> bool {
    connected(seed)
        && ["tcp", "tcp6"].iter().all(|table| {
            std::fs::read_to_string(format!("/proc/net/{table}"))
                .expect("TCP table")
                .lines()
                .skip(1)
                .all(|line| line.split_ascii_whitespace().nth(3) != Some("0A"))
        })
}

fn connected(seed: &Peer) -> bool {
    let port = format!(":{:04X}", seed.port());
    std::fs::read_to_string("/proc/net/tcp6")
        .expect("IPv6 sockets")
        .lines()
        .skip(1)
        .any(|line| {
            let mut fields = line.split_ascii_whitespace();
            fields.nth(2).expect("remote address").ends_with(&port) && fields.next() == Some("01")
        })
}
