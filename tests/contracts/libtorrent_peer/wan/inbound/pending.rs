//! An accepted TCP socket consumes a slot even before it names a torrent.
//! Revocation must close it without forcing the writer to retire.

use super::*;
use std::net::TcpStream;

#[test]
fn isolated_wan_the_handshake_is_counted_and_closed_before_another_grant() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let ip = Ipv4Addr::new(11, 0, 0, 1);
    let index = std::fs::read_to_string("/sys/class/net/lo/ifindex").expect("lo index");
    let port = port();
    let config =
        ListenerConfig::new(ip, index.trim().parse().expect("index"), port).expect("listener");
    let (storage, task) = profile::create(&[]);
    let t = profile::attach_with(
        &storage.database.path(),
        storage._workspace.path(),
        task,
        |d| d.with_listener(config).expect("pin"),
    );
    let caps = [Listen].into();
    apply(&t, true, caps);
    let mut peer = TcpStream::connect((ip, port)).expect("before handshake");
    let action = t
        .host
        .store
        .network_status(t.host.history, t.binding)
        .expect("status")
        .latest
        .expect("grant")
        .action;
    poll("handshake slot", || {
        let NetworkInspection::Observed(read) = t.driver.inspect_network(&action) else {
            panic!("pending peer must not invalidate listener");
        };
        assert!(read.matches(&action));
        (read.connections.tcp_in == 1).then_some(())
    });
    inspect(
        &t,
        true,
        NetworkConnections {
            tcp_in: 1,
            inbound: 1,
            ipv4: 1,
            ..Default::default()
        },
    );
    apply(&t, false, caps);
    peer.set_read_timeout(Some(Duration::from_secs(2)))
        .expect("read timeout");
    assert!(match peer.read(&mut [0; 1]) {
        Ok(n) => n == 0,
        Err(e) => e.kind() == std::io::ErrorKind::ConnectionReset,
    });
    inspect(&t, false, NetworkConnections::default());
    apply(&t, true, caps);
    inspect(&t, true, NetworkConnections::default());
    apply(&t, false, caps);
    t.driver.close().expect("close");
    eprintln!("ITO_LINK slow_handshake=passed");
}

#[test]
fn isolated_wan_an_occupied_port_converges_on_a_stable_closed_assignment() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let ip = Ipv4Addr::new(11, 0, 0, 1);
    let index = std::fs::read_to_string("/sys/class/net/lo/ifindex").expect("lo index");
    let taken = TcpListener::bind((ip, 0)).expect("reserve conflicting port");
    let port = taken.local_addr().expect("listener address").port();
    let config =
        ListenerConfig::new(ip, index.trim().parse().expect("index"), port).expect("listener");
    let (storage, task) = profile::create(&[]);
    let t = profile::attach_with(
        &storage.database.path(),
        storage._workspace.path(),
        task,
        |d| d.with_listener(config).expect("pin"),
    );
    assert!(t.driver.network_hold(t.binding).is_none());
    configure(&t, true, [Listen].into(), false);
    drop(taken);
    for _ in 0..3 {
        assert!(t.driver.network_hold(t.binding).is_some());
        inspect(&t, false, NetworkConnections::default());
    }
    t.driver.close().expect("close");
    eprintln!("ITO_LINK listener_backoff=passed");
}
