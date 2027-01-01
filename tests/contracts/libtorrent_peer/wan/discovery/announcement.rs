//! The IPv6 listener and discovery socket share an address, not a port.
//! The IPv4 router is reached from another address than the listener.

use super::{Dht, Ipv6, LOCAL, Listen, Lookup, Router, get_peers, managed};
use crate::wan::{
    ManagedDir, isolated,
    managed::{WAIT, add, client, file, options, ready},
    peer, poll, slots,
    tls::Dns,
};
use ito_profile::{
    Activity, Discovery, Listening, ManagedProfile, Mapping, NetworkLimits, NetworkSettings,
    ReadStatus, ShutdownState,
};
use std::{
    io::{ErrorKind, Write},
    net::{SocketAddr, TcpListener, UdpSocket},
    process::{Command, Stdio},
    sync::{Arc, atomic::Ordering},
};

const FIRST: u16 = 24_300;
const PORT: u16 = FIRST + 1;

#[test]
fn isolated_wan_managed_dht_advertises_only_the_verified_listener_on_its_own_address() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let _slot = slots::Slot::acquire();
    let v4 = managed::router();
    let v6 = Router::new(peer::LOCAL6.into());
    assert_eq!(v4.source, LOCAL);
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let dns = Arc::new(Dns::default());
    let options = options(&db, &root)
        .resolver(dns.clone())
        .listening_port(FIRST)
        .expect("port block")
        .dht_bootstrap(&[&v4.bootstrap.to_string(), &v6.bootstrap.to_string()])
        .expect("isolated routers");
    let host = ManagedProfile::create(options).expect("profile");
    let app = client(&host);
    let task = add(&app, &peer::metainfo());
    ready(&app, task);
    assert_eq!(
        app.task_view(task.task).expect("offline").status.listening,
        Listening::Off
    );
    assert!(TcpListener::bind((peer::LOCAL6, PORT)).is_ok());
    let settings = NetworkSettings::new(
        [Listen, Ipv6, Dht].into(),
        NetworkLimits::new(Some(16), Some(2_000_000), Some(1_000_000)).expect("rates"),
    )
    .expect("no outbound peer transport or tracker");
    host.configure_network(settings, Default::default())
        .expect("grant");
    let origin4 = v4.respond(None);
    let origin6 = v6.respond(None);
    assert_ne!(origin6.port(), PORT);
    // A listener on the same interface but another address cannot be
    // reached at the address a remote IPv4 DHT node would publish.
    assert!(TcpListener::bind((LOCAL, PORT)).is_ok());
    let other = lookup(&v4, origin4);
    answer(&v4, origin4, other.transaction, b"wrong4");

    // Ordinary lookup and token collection are independent traversals.
    // Neither reply offers an outbound peer. Only a current token may
    // authorize an announcement, regardless of traversal order.
    let first = lookup(&v6, origin6);
    let second = lookup(&v6, origin6);
    assert_ne!(first.transaction, second.transaction);
    assert_eq!(first.node, second.node);
    answer(&v6, origin6, second.transaction, b"live02");
    answer(&v6, origin6, first.transaction, b"live01");
    let advertised = announcement(&v6, origin6, first.node);
    assert_eq!(advertised, PORT);
    assert_eq!(
        TcpListener::bind((origin6.ip(), advertised))
            .expect_err("actual listener")
            .kind(),
        ErrorKind::AddrInUse
    );
    poll("observed announced port", || {
        let view = app.task_view(task.task).expect("listener");
        let network = view.status.network?;
        assert_eq!(network.settings(), settings);
        (view.status.discovery == Discovery::Active
            && view.status.listening
                == Listening::Active {
                    port: advertised,
                    utp: false,
                    mapping: Mapping::Off,
                })
        .then_some(())
    });
    // A duplicate token cannot authorize a second transmission.
    answer(&v6, origin6, first.transaction, b"live01");
    answer(&v6, origin6, second.transaction, b"live02");
    inbound(advertised);
    poll("inbound download without an outbound grant", || {
        let view = app.task_view(task.task).expect("completion");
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
    assert_eq!(dns.0.load(Ordering::Acquire), 0);
    let _listener = TcpListener::bind((peer::LOCAL6, advertised)).expect("listener closed");
    for (router, origin) in [(v4, origin4), (v6, origin6)] {
        let _free = UdpSocket::bind(origin).expect("shared socket closed");
        router.socket.set_nonblocking(true).expect("inspect queue");
        assert!(
            matches!(router.socket.recv(&mut [0]), Err(e) if e.kind() == ErrorKind::WouldBlock)
        );
    }
    eprintln!("ITO_LINK dht_announcement=passed");
}

fn lookup(router: &Router, origin: SocketAddr) -> Lookup {
    let mut bytes = [0; 1501];
    let (n, sender) = router.socket.recv_from(&mut bytes).expect("topic lookup");
    assert_eq!(sender, origin);
    let lookup = get_peers(&bytes[..n]).expect("read-only get_peers");
    assert_eq!(&lookup.topic, peer::HASH);
    lookup
}

fn answer(router: &Router, origin: SocketAddr, tx: [u8; 16], token: &[u8; 6]) {
    let mut bytes = b"d1:rd2:id20:NNNNNNNNNNNNNNNNNNNN".to_vec();
    if origin.is_ipv6() {
        bytes.extend_from_slice(b"6:nodes60:");
    } else {
        bytes.extend_from_slice(b"5:nodes0:");
    }
    bytes.extend_from_slice(b"5:token6:");
    bytes.extend(token);
    bytes.extend_from_slice(b"e1:t16:");
    bytes.extend(tx);
    bytes.extend_from_slice(b"1:y1:re");
    router.socket.send_to(&bytes, origin).expect("return token");
}

// Parse the pinned KRPC layout at field boundaries. None of its binary
// strings is searched for a port, transaction or read-only flag.
fn announcement(router: &Router, origin: SocketAddr, node: [u8; 20]) -> u16 {
    let mut bytes = [0; 1501];
    let (n, sender) = router.socket.recv_from(&mut bytes).expect("announcement");
    assert_eq!(sender, origin);
    let args = bytes[..n]
        .strip_prefix(b"d1:ad2:id20:")
        .and_then(|rest| rest.strip_prefix(&node))
        .and_then(|rest| rest.strip_prefix(b"9:info_hash20:"))
        .and_then(|rest| rest.strip_prefix(peer::HASH))
        .and_then(|rest| rest.strip_prefix(b"4:porti"))
        .expect("explicit port and exact topic, no implied port");
    let end = args.iter().position(|&b| b == b'e').expect("port end");
    let port = str::from_utf8(&args[..end])
        .expect("numeric port")
        .parse::<u16>()
        .expect("bounded port");
    let (token, rest) = args[end..]
        .strip_prefix(b"e4:seedi0e5:token6:")
        .and_then(|rest| rest.split_first_chunk::<6>())
        .expect("non-seeding announcement token");
    assert!(token == b"live01" || token == b"live02");
    let (tx, rest) = rest
        .strip_prefix(b"e1:q13:announce_peer2:roi1e1:t16:")
        .and_then(|rest| rest.split_first_chunk::<16>())
        .expect("read-only announce_peer");
    let (_, end) = rest
        .strip_prefix(b"1:v4:LT")
        .and_then(|tail| tail.split_first_chunk::<2>())
        .expect("version");
    assert_eq!(end, b"1:y1:qe");
    let mut reply = b"d1:rd2:id20:NNNNNNNNNNNNNNNNNNNNe1:t16:".to_vec();
    reply.extend(tx);
    reply.extend_from_slice(b"1:y1:re");
    router.socket.send_to(&reply, origin).expect("acknowledge");
    port
}

fn inbound(port: u16) {
    let script = concat!(
        include_str!("../inbound/utp.py"),
        "\n",
        include_str!("../inbound/seed.py")
    );
    let mut seed = Command::new("python3")
        .args(["-I", "-B", "-c", script, "tcp6", &port.to_string(), "0"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("incoming seed");
    let start = seed.stdin.take().expect("gate").write_all(b"S");
    let output = seed.wait_with_output().expect("seed completion");
    start.expect("release seed");
    assert!(output.status.success());
    assert_eq!(output.stdout, b"H");
}
