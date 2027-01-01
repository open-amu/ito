//! Only the tracker speaks IPv4. Its sole candidate comes from peers6,
//! and the application has no IPv4 transfer listener or other discovery.

#[path = "tracker_ipv6/outbound.rs"]
mod outbound;

use super::*;
use ito_domain::NetworkCapability::{HttpTracker, Ipv6, Listen, OutboundTcp};
use ito_libtorrent::ListenerConfig;
use ito_ports::network::NetworkConnections;
use std::{net::UdpSocket, num::NonZeroU32};

fn listener(port: u16) -> ListenerConfig {
    let index = std::fs::read_to_string("/sys/class/net/lo/ifindex").expect("isolated link");
    let interface = index.trim().parse::<NonZeroU32>().expect("interface index");
    ListenerConfig::new_ipv6(peer::LOCAL6, interface, port).expect("IPv6 only")
}

pub(super) fn interrupt(cut: &cut::Cut) -> ! {
    let trial = cut.attach(|driver| driver.with_listener(listener(cut.port())).expect("IPv6"));
    let policy = apply(
        &trial,
        true,
        [Listen, Ipv6, OutboundTcp, HttpTracker].into(),
    );
    let grant = cut::action(&trial);
    trial.driver.start_transfer(&trial.task()).expect("start");
    announce(
        &trial,
        &policy,
        ito_ports::network::TrackerProtocol::Http,
        1,
    );
    poll("initial IPv6 candidate", || {
        trial.driver.pump(trial.binding).expect("connect");
        let live = cut::read(&trial, &grant);
        assert!(live.listening);
        assert_eq!(live.connections.ipv4, 0);
        (live.connections.ipv6 == 1 && live.connections.http_tracker == 1).then_some(())
    });
    cut.hold()
}

#[test]
fn isolated_wan_an_ipv4_tracker_supplies_the_only_ipv6_peer_and_withdrawal_closes_the_route() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let port = inbound::port();
    let (first, barrier) = Peer::gated_seed6();
    let old = Station::http_peers6(&first);
    let (seed, gate) = Peer::gated_seed6();
    let station = Station::http_peers6(&seed);
    let (storage, task) = profile::create(&[&old, &station]);
    cut::kill(&storage, task, "ipv6", port);
    old.announced();
    drop(barrier);
    drop(first);
    let trial = profile::restart_route(&storage, task, |driver| {
        driver
            .with_listener(listener(port))
            .expect("pin IPv6 interface")
    });
    assert!(UdpSocket::bind((peer::LOCAL6, port)).is_ok());
    assert!(TcpListener::bind((peer::LOCAL6, port)).is_ok());
    let caps = [Listen, Ipv6, OutboundTcp, HttpTracker].into();
    let policy = apply(&trial, true, caps);
    let action = || {
        trial
            .host
            .store
            .network_status(trial.host.history, trial.binding)
            .expect("tracker status")
            .latest
            .expect("applied action")
            .action
    };
    let grant = action();
    trial.driver.start_transfer(&trial.task()).expect("start");
    let selection = trial
        .task()
        .confirmed_selection()
        .expect("restored selection");
    let denied = (Ipv4Addr::new(11, 0, 0, 1), seed.port()).into();
    assert_eq!(
        trial
            .driver
            .connect_peers(&grant, selection, station.protocol, &[denied]),
        Err(TrackerError::Forbidden)
    );
    announce(&trial, &policy, station.protocol, 2);

    // The seed could disconnect upon completion. Inspect the live outbound
    // socket before releasing its handshake and allowing the first block.
    poll("IPv6 peer from HTTP tracker", || {
        trial.driver.pump(trial.binding).expect("connect");
        let NetworkInspection::Observed(live) = trial.driver.inspect_network(&grant) else {
            panic!("no readback for the applied route")
        };
        assert!(live.matches(&grant));
        assert!(live.listening);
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
        Some(())
    });
    assert_eq!(seed.bytes(), 0);
    gate.send(()).expect("release seed");
    transfer::wait_for_pieces(&trial, 0..16);
    station.check(&seed);
    let expected = peer::payload();
    assert_eq!(seed.bytes(), expected.len());
    let file = &layout::payloads(&trial.directory, 1)[0];
    assert_eq!(std::fs::read(file).expect("payload"), expected);

    apply(&trial, false, caps);
    let withdrawn = action();
    assert!(withdrawn.sequence > grant.sequence);
    let NetworkInspection::Observed(closed) = trial.driver.inspect_network(&withdrawn) else {
        panic!("no withdrawal proof")
    };
    assert!(closed.matches(&withdrawn));
    assert_eq!(closed.actual, NetworkSettings::CLOSED);
    assert_eq!(closed.connections, NetworkConnections::default());
    assert!(UdpSocket::bind((peer::LOCAL6, port)).is_ok());
    assert!(TcpListener::bind((peer::LOCAL6, port)).is_ok());
    poll("seed disconnected", || seed.disconnected().then_some(()));
    trial.driver.close().expect("close");
    seed.finish();
    eprintln!("ITO_LINK tracker_ipv6=passed");
}
