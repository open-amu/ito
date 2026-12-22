//! End-to-end UDP discovery under a caller-provided Linux network namespace.
//! No opt-in alone is sufficient. Require a local route and no external link.

#[path = "discovery/node.rs"]
mod node;
#[path = "discovery/pex.rs"]
mod pex;

use ito_lt_sys::{
    DiscoverySession, MAX_DHT_BOOTSTRAP, MAX_DHT_PEERS, MAX_DHT_TOPICS, NativeError, NativeSession,
};
use node::Node;
use std::{
    net::{Ipv4Addr, TcpListener, UdpSocket},
    thread,
    time::{Duration, Instant},
};

// The upstream dark-Internet filter intentionally ignores the tracker
// fixture's prefix. Use a second isolated /32 without disabling that filter.
const LOCAL: Ipv4Addr = Ipv4Addr::new(12, 0, 0, 1);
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
}

fn wait(mut ready: impl FnMut() -> bool) {
    let limit = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < limit, "missing discovery observation");
        thread::sleep(Duration::from_millis(5));
    }
}

fn exercise(read_only: bool) {
    let node = Node::new();
    let mut owner =
        DiscoverySession::new(LOCAL, &[node.address()], read_only).expect("UDP-only discovery");
    let initial = owner.status().expect("readback");
    assert!(initial.running && !initial.lost && initial.read_only == read_only);
    let _tcp = TcpListener::bind((LOCAL, initial.port)).expect("no incidental TCP");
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
        assert_eq!(page.peers, [std::net::SocketAddrV4::new(LOCAL, 16385)]);
        true
    });
    let transfer = TcpListener::bind((LOCAL, 0)).expect("transfer listener");
    let port = transfer.local_addr().expect("port").port();
    if read_only {
        assert_eq!(owner.announce(TOPIC, port), Err(NativeError::Invalid));
    } else {
        owner.announce(TOPIC, port).expect("explicit port");
        node.reply(initial.port, "get_peers", Some(0));
        node.reply(initial.port, "announce_peer", Some(port));
        node.denied_sender(initial.port, &owner);
    }
    assert!(owner.status().expect("ready").running);
    owner.close().expect("synchronous stop");
    let _released = UdpSocket::bind((LOCAL, initial.port)).expect("UDP released");
    node.quiet();
}

fn budgets() {
    let nodes = (0..MAX_DHT_BOOTSTRAP)
        .map(|_| Node::new())
        .collect::<Vec<_>>();
    let routers = nodes.iter().map(Node::address).collect::<Vec<_>>();
    DiscoverySession::new(LOCAL, &routers, true)
        .expect("exact bootstrap limit")
        .close()
        .expect("join");
    for count in [MAX_DHT_PEERS, MAX_DHT_PEERS + 1] {
        let node = Node::new();
        let mut owner = DiscoverySession::new(LOCAL, &[node.address()], true).expect("open");
        let port = owner.status().expect("inspect").port;
        node.reply(port, "get_peers", None);
        wait(|| owner.status().expect("bootstrap").bootstrapped);
        owner.lookup(TOPIC).expect("lookup");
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
    for mode in [true, false] {
        exercise(mode);
        transfer.post_stats().expect("unaffected worker");
    }
    budgets();
    for enabled in [false, true] {
        pex::exercise(enabled);
    }
    println!("PASS: isolated PEX negotiation and explicit admission");
    transfer.close().expect("close");
    println!(
        "PASS: isolated UDP bootstrap, query, candidate filtering, explicit port and revocation"
    );
}
