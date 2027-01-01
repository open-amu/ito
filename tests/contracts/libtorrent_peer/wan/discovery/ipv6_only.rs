//! A separate loopback namespace has two public-shaped IPv6 addresses and
//! no IPv4 routes. The bootstrap response alone cannot supply a peer.

use super::{Dht, Ipv6, Listen, OutboundTcp, Router, managed};
use crate::wan::{
    ManagedDir, Peer,
    managed::{WAIT, add, client, file, ready},
    peer, poll, slots,
    tls::Dns,
};
use ito_profile::{
    Activity, Discovery, Listening, NetworkDenial, NetworkLimits, NetworkSettings, ReadStatus,
    ShutdownState,
};
use std::{
    fs,
    net::{Ipv6Addr, UdpSocket},
    sync::{Arc, atomic::Ordering},
};

// The ordinary WAN preflight requires an IPv4 bind and cannot guard this
// namespace. Reject extra interfaces, IPv4 local routes and v6 gateways.
fn isolated() {
    let table = |file| fs::read_to_string(file).expect("namespace table");
    let devices = table("/proc/net/dev");
    let names: Vec<_> = devices
        .lines()
        .skip(2)
        .map(|row| row.split_once(':').expect("interface").0.trim())
        .collect();
    assert_eq!(names, ["lo"]);
    assert_eq!(table("/proc/net/route").lines().count(), 1);
    assert!(!table("/proc/net/fib_trie").contains("|--"));
    let mut found = [false; 2];
    for row in table("/proc/net/ipv6_route").lines() {
        let fields: Vec<_> = row.split_ascii_whitespace().collect();
        assert_eq!(fields.len(), 10);
        assert_eq!(fields[9], "lo");
        let number = |index: usize| u128::from_str_radix(fields[index], 16).expect("hex field");
        assert!((2..5).all(|i| number(i) == 0));
        let flags = number(8);
        assert_eq!(flags & 2, 0, "unexpected gateway");
        if number(0) == 0 && number(1) == 0 && flags & 0x200 != 0 {
            continue; // Linux's built-in unreachable default.
        }
        assert_eq!(number(1), 128);
        assert_eq!(flags & 0x8000_0001, 0x8000_0001);
        let ip = Ipv6Addr::from(number(0));
        if !ip.is_loopback() {
            let at = [peer::LOCAL6, peer::NEAR6]
                .iter()
                .position(|&known| known == ip)
                .expect("unexpected route");
            found[at] = true;
        }
    }
    assert_eq!(found, [true; 2]);
}

// The seed drops its own listening socket before waiting at the handshake
// gate. Any remaining TCP listener belongs to an unexpected service.
fn only_outbound(port: u16) -> bool {
    let mut connected = false;
    let remote = format!(":{port:04X}");
    for table in ["tcp", "tcp6"] {
        let sockets = fs::read_to_string(format!("/proc/net/{table}")).expect("socket table");
        for row in sockets.lines().skip(1) {
            let mut fields = row.split_ascii_whitespace();
            let peer = fields.nth(2).expect("peer");
            let state = fields.next().expect("socket state");
            if state == "0A" {
                return false;
            }
            connected |= table == "tcp6" && peer.ends_with(&remote) && state == "01";
        }
    }
    connected
}

#[test]
fn a_managed_ipv6_only_download_needs_no_listener_or_tracker() {
    if std::env::var("ITO_WAN_IPV6_ONLY").as_deref() != Ok("1") {
        return;
    }
    assert_eq!(std::env::var("ITO_ISOLATED_WAN").as_deref(), Ok("1"));
    isolated();
    let _slot = slots::Slot::acquire();
    let router = Router::new(peer::LOCAL6.into());
    let (seed, gate) = Peer::gated_seed6();
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let dns = Arc::new(Dns::default());
    let host = managed::create(&db, &root, &router, &dns);
    let app = client(&host);
    let task = add(&app, &peer::metainfo());
    ready(&app, task);
    let before = app.task_view(task.task).expect("unconfirmed").status;
    assert_eq!(before.listening, Listening::Off);
    assert_eq!(before.discovery, Discovery::Off);
    assert!(before.network.is_none());
    let settings = NetworkSettings::new(
        [OutboundTcp, Ipv6, Dht].into(),
        NetworkLimits::new(Some(16), Some(2_000_000), Some(1_000_000)).expect("rates"),
    )
    .expect("only DHT and direct TCP");
    let grant = host
        .configure_network(settings, Default::default())
        .expect("confirm");
    let origin = router.respond(None);
    assert!(origin.is_ipv6());
    assert_eq!(router.respond(Some(&seed)), origin);
    poll("verified IPv6 discovery and outbound connection", || {
        let view = app.task_view(task.task).expect("authorized");
        assert_eq!(view.status.listening, Listening::Off);
        let policy = view.status.network?;
        if policy.network_version() != grant.policy().network_version()
            || view.status.discovery != Discovery::Active
            || !only_outbound(seed.port())
        {
            return None;
        }
        assert_eq!(policy.settings(), settings);
        assert_eq!(policy.denial(Dht), None);
        assert_eq!(policy.denial(Ipv6), None);
        assert_eq!(policy.denial(Listen), Some(NetworkDenial::NotRequested));
        Some(())
    });
    assert_eq!(seed.bytes(), 0);
    gate.send(()).expect("release IPv6 handshake");
    poll("verified download from the DHT peer", || {
        let view = app.task_view(task.task).expect("download");
        assert_eq!(view.record.control_version, task.control_version);
        assert_eq!(view.status.listening, Listening::Off);
        (view.record.completion()?.all_verified() && view.status.activity == Activity::Idle)
            .then_some(())
    });
    let reader = app.open_reader(task.task, file(), WAIT).expect("reader");
    let expected = peer::payload();
    let mut bytes = vec![0; expected.len()];
    assert_eq!(reader.read_at(0, &mut bytes, WAIT), Ok(ReadStatus::Ready));
    assert_eq!(bytes, expected);
    reader.cancel();
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(seed.finish(), expected.len());
    assert_eq!(dns.0.load(Ordering::Acquire), 0);
    let _closed = UdpSocket::bind(origin).expect("DHT port released");
    isolated();
    eprintln!("ITO_LINK managed_ipv6_only=passed");
}
