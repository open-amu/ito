//! End-to-end UDP discovery under a caller-provided Linux network namespace.
//! No opt-in alone is sufficient. Require a local route and no external link.

#[path = "discovery/node.rs"]
mod node;
#[path = "discovery/pex.rs"]
mod pex;

use ito_lt_sys::{
    DiscoveryMode, DiscoverySession, MAX_DHT_BOOTSTRAP, MAX_DHT_PEERS, MAX_DHT_TOPICS, NativeError,
    NativeSession,
};
use node::Node;
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, UdpSocket},
    thread,
    time::{Duration, Instant},
};

// The upstream dark-Internet filter intentionally ignores the tracker
// fixture's prefix. Use a second isolated /32 without disabling that filter.
const LOCAL: Ipv4Addr = Ipv4Addr::new(12, 0, 0, 1);
const LOCAL6: Ipv6Addr = Ipv6Addr::new(0x2001, 0x4860, 1, 0, 0, 0, 0, 1);
const TOPIC: [u8; 20] = [b'T'; 20];

fn isolated() {
    assert_eq!(std::env::consts::OS, "linux");
    assert_eq!(std::env::var("ITO_ISOLATED_WAN").as_deref(), Ok("1"));
    let dev = std::fs::read_to_string("/proc/net/dev").expect("isolated interfaces");
    let names = dev
        .lines()
        .skip(2)
        .map(|line| line.split_once(':').expect("interface").0.trim())
        .collect::<Vec<_>>();
    assert_eq!(names, ["lo"]);
    let table = std::fs::read_to_string("/proc/net/route").expect("isolated routes");
    assert_eq!(table.lines().count(), 1);
    assert!(UdpSocket::bind((LOCAL, 0)).is_ok());
    assert!(UdpSocket::bind((LOCAL6, 0)).is_ok());
}

fn wait(mut ready: impl FnMut() -> bool) {
    let limit = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < limit, "missing discovery observation");
        thread::sleep(Duration::from_millis(5));
    }
}

fn exercise(local: IpAddr, mode: DiscoveryMode) {
    let node = Node::new(local);
    let mut owner =
        DiscoverySession::new(local, &[node.address()], mode).expect("UDP-only discovery");
    let initial = owner.status().expect("readback");
    assert!(initial.running && !initial.lost && initial.mode == mode);
    let _tcp = TcpListener::bind((local, initial.port)).expect("no incidental TCP");
    assert_eq!(owner.lookup(TOPIC), Err(NativeError::Busy));
    node.reply(initial.port, "get_peers", None);
    wait(|| owner.status().expect("bootstrap").bootstrapped);
    owner.lookup(TOPIC).expect("authorized query");
    assert_eq!(owner.lookup(TOPIC), Err(NativeError::Busy));
    node.reply(initial.port, "get_peers", Some(0));
    wait(|| {
        let Some(page) = owner.poll().expect("copied alerts") else {
            return false;
        };
        assert_eq!(page.topic, TOPIC);
        assert_eq!(page.peers, [SocketAddr::new(local, 16385)]);
        true
    });
    let transfer = TcpListener::bind((local, 0)).expect("transfer listener");
    let port = transfer.local_addr().expect("port").port();
    if mode == DiscoveryMode::ReadOnly {
        assert_eq!(owner.announce(TOPIC, port), Err(NativeError::Invalid));
    } else {
        owner.announce(TOPIC, port).expect("explicit port");
        node.reply(initial.port, "get_peers", Some(0));
        node.reply(initial.port, "announce_peer", Some(port));
    }
    node.denied_sender(initial.port, &owner);
    assert!(owner.status().expect("ready").running);
    owner.close().expect("synchronous stop");
    let _released = UdpSocket::bind((local, initial.port)).expect("UDP released");
    node.quiet();
}

fn independent_tables() {
    let lookup = |local| {
        let node = Node::new(local);
        let mut owner =
            DiscoverySession::new(local, &[node.address()], DiscoveryMode::ReadOnly).expect("open");
        let port = owner.status().expect("inspect").port;
        node.reply(port, "get_peers", None);
        wait(|| owner.status().expect("bootstrap").bootstrapped);
        let grant = owner.lookup(TOPIC).expect("independent cooldown");
        (node, owner, port, grant)
    };
    let (_node4, v4, port4, grant4) = lookup(LOCAL.into());
    let (node6, mut v6, port6, grant6) = lookup(LOCAL6.into());
    assert_ne!(grant4, grant6);
    assert_eq!(v6.release(grant4), Err(NativeError::Stale));
    // Revoke the first worker while both lookups are outstanding.
    v4.close().expect("revoke IPv4");
    let _released4 = UdpSocket::bind((LOCAL, port4)).expect("released IPv4");
    node6.reply(port6, "get_peers", Some(0));
    wait(|| {
        v6.poll().expect("surviving worker").is_some_and(|page| {
            page.topic == TOPIC && page.peers == [SocketAddr::new(LOCAL6.into(), 16385)]
        })
    });
    v6.close().expect("revoke IPv6");
    let _released6 = UdpSocket::bind((LOCAL6, port6)).expect("released IPv6");
}

fn budgets() {
    let nodes = (0..MAX_DHT_BOOTSTRAP)
        .map(|_| Node::new(LOCAL.into()))
        .collect::<Vec<_>>();
    let routers = nodes.iter().map(Node::address).collect::<Vec<_>>();
    DiscoverySession::new(LOCAL.into(), &routers, DiscoveryMode::ReadOnly)
        .expect("exact bootstrap limit")
        .close()
        .expect("join");
    for count in [MAX_DHT_PEERS, MAX_DHT_PEERS + 1] {
        let node = Node::new(LOCAL.into());
        let mut owner =
            DiscoverySession::new(LOCAL.into(), &[node.address()], DiscoveryMode::ReadOnly)
                .expect("open");
        let port = owner.status().expect("inspect").port;
        node.reply(port, "get_peers", None);
        wait(|| owner.status().expect("bootstrap").bootstrapped);
        let first = owner.lookup(TOPIC).expect("lookup");
        node.candidates(port, count);
        if count == MAX_DHT_PEERS {
            wait(|| {
                owner
                    .poll()
                    .expect("full page")
                    .is_some_and(|page| page.peers.len() == count)
            });
            for index in 1..MAX_DHT_TOPICS {
                owner
                    .lookup([u8::try_from(index).expect("topic"); 20])
                    .expect("within grant");
            }
            assert_eq!(owner.lookup([255; 20]), Err(NativeError::Invalid));
            owner.release(first).expect("return one topic");
            let ninth = owner.lookup([255; 20]).expect("same socket, ninth topic");
            assert_eq!(owner.release(first), Err(NativeError::Stale));
            assert_eq!(owner.lookup(TOPIC), Err(NativeError::Invalid));
            assert_eq!(owner.status().expect("same table").port, port);
            owner.release(ninth).expect("return ninth");
            let fresh = owner.lookup(TOPIC).expect("new grant");
            assert_ne!(fresh, first);
            assert_eq!(owner.release(first), Err(NativeError::Stale));
            assert_eq!(owner.lookup(TOPIC), Err(NativeError::Busy));
        } else {
            wait(|| owner.status().expect("loss").lost);
            let retired = owner.status().expect("retired");
            assert!(!retired.running && retired.port == 0);
            assert!(owner.poll().is_err());
            assert!(UdpSocket::bind((LOCAL, port)).is_ok());
        }
    }
}

fn main() {
    isolated();
    let mut transfer = NativeSession::open(16).expect("closed transfer-independent session");
    for mode in [
        DiscoveryMode::ReadOnly,
        DiscoveryMode::Node,
        DiscoveryMode::Client,
    ] {
        exercise(LOCAL.into(), mode);
        exercise(LOCAL6.into(), mode);
        transfer.post_stats().expect("unaffected worker");
    }
    independent_tables();
    println!("PASS: isolated IPv4 and IPv6 DHT routing tables");
    budgets();
    node::revocation::exercise();
    node::revocation::announcements();
    for enabled in [false, true] {
        pex::exercise(enabled);
    }
    println!("PASS: isolated PEX negotiation and explicit admission");
    transfer.close().expect("close");
    println!(
        "PASS: isolated UDP bootstrap, query, candidate filtering, explicit port and revocation"
    );
}
