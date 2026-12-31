//! A real KRPC response is the only source of each sixteen-piece transfer.
//! In dual mode the IPv4 table has no suggestions and IPv6 supplies the seed.

#[path = "discovery/announcement.rs"]
mod announcement;
#[path = "discovery/ipv6_only.rs"]
mod ipv6_only;
#[path = "discovery/managed.rs"]
mod managed;
#[path = "discovery/shared.rs"]
mod shared;
#[path = "discovery/v2.rs"]
mod v2;

use super::*;
use ito_domain::NetworkCapability::{Dht, Ipv6, Listen, OutboundTcp};
use ito_libtorrent::{DiscoveryConfig, ListenerConfig};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};

const LOCAL: Ipv4Addr = Ipv4Addr::new(12, 0, 0, 1);

struct Lookup {
    node: [u8; 20],
    topic: [u8; 20],
    transaction: [u8; 16],
}

// These are the pinned get_peers and bootstrap layouts. Every binary
// field can contain what looks like a key, including the transaction.
fn get_peers(packet: &[u8]) -> Option<Lookup> {
    let args = packet.strip_prefix(b"d1:ad")?;
    let args = args.strip_prefix(b"2:bsi1e").unwrap_or(args);
    let (node, args) = args.strip_prefix(b"2:id20:")?.split_first_chunk()?;
    let (topic, query) = args.strip_prefix(b"9:info_hash20:")?.split_first_chunk()?;
    let (transaction, tail) = query
        .strip_prefix(b"e1:q9:get_peers2:roi1e1:t16:")?
        .split_first_chunk()?;
    let (_, end) = tail.strip_prefix(b"1:v4:LT")?.split_first_chunk::<2>()?;
    (end == b"1:y1:qe").then_some(Lookup {
        node: *node,
        topic: *topic,
        transaction: *transaction,
    })
}

struct Router {
    socket: UdpSocket,
    bootstrap: SocketAddr,
    source: IpAddr,
}

impl Router {
    fn new(ip: IpAddr) -> Self {
        let socket = UdpSocket::bind((ip, 0)).expect("isolated router");
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("deadline");
        let bootstrap = socket.local_addr().expect("bound");
        Self {
            socket,
            bootstrap,
            source: ip,
        }
    }

    fn respond(&self, seed: Option<&Peer>) -> SocketAddr {
        self.respond_for(seed, peer::HASH)
    }

    fn respond_for(&self, seed: Option<&Peer>, topic: &[u8; 20]) -> SocketAddr {
        let mut packet = [0; 1501];
        let (n, origin) = self.socket.recv_from(&mut packet).expect("lookup");
        assert_eq!(origin.ip(), self.source);
        let lookup = get_peers(&packet[..n]).expect("read-only query");
        let mut response = b"d1:rd2:id20:NNNNNNNNNNNNNNNNNNNN".to_vec();
        if origin.is_ipv6() {
            response.extend_from_slice(b"6:nodes60:");
        } else {
            response.extend_from_slice(b"5:nodes0:");
        }
        response.extend_from_slice(b"5:token6:issued");
        if let Some(peer) = seed {
            assert_eq!(&lookup.topic, topic);
            if origin.is_ipv6() {
                response.extend_from_slice(b"6:valuesl18:");
                response.extend(peer::NEAR6.octets());
            } else {
                response.extend_from_slice(b"6:valuesl6:\x0b\x00\x00\x01");
            }
            response.extend_from_slice(&peer.port().to_be_bytes());
            response.push(b'e');
        }
        response.extend_from_slice(b"e1:t16:");
        response.extend_from_slice(&lookup.transaction);
        response.extend_from_slice(b"1:y1:re");
        self.socket.send_to(&response, origin).expect("response");
        origin
    }
}

pub(super) fn interrupt(cut: &cut::Cut) -> ! {
    let router = Router::new(LOCAL.into());
    let config = DiscoveryConfig::peer_exchange()
        .with_family(router.source, &[router.bootstrap])
        .expect("initial DHT table");
    let trial = cut.attach(|driver| driver.with_discovery(config).expect("enroll"));
    apply(&trial, true, [OutboundTcp, Dht].into());
    let lookup = router.respond(None);
    let grant = cut::action(&trial);
    trial.driver.start_transfer(&trial.task()).expect("query");
    let query = std::thread::spawn(move || router.respond(None));
    poll("first read-only DHT query", || {
        trial.driver.pump(trial.binding).expect("lookup");
        query.is_finished().then_some(())
    });
    assert_eq!(query.join().expect("peer query"), lookup);
    let physical = cut::read(&trial, &grant);
    assert!(physical.dht_authorized);
    assert_eq!(physical.connections, Default::default());
    cut.hold()
}

fn transfer_from(routers: Vec<Router>, listener: Option<ListenerConfig>, seed: Peer) {
    let mut config = DiscoveryConfig::peer_exchange();
    for router in &routers {
        config = config
            .with_family(router.source, &[router.bootstrap])
            .expect("bootstrap");
    }
    let caps = if listener.is_some() {
        [OutboundTcp, Dht, Listen, Ipv6].into()
    } else {
        [OutboundTcp, Dht].into()
    };
    let (storage, id) = profile::create(&[]);
    let enroll = |driver: Libtorrent<WriteHandle>| {
        let driver = driver.with_discovery(config).expect("enroll");
        match listener {
            Some(listener) => driver.with_listener(listener).expect("listener"),
            None => driver,
        }
    };
    let trial = if routers.len() == 1 && routers[0].source == IpAddr::V4(LOCAL) {
        cut::kill(&storage, id, "dht", 0);
        profile::restart_route(&storage, id, enroll)
    } else {
        profile::attach_with(
            &storage.database.path(),
            storage._workspace.path(),
            id,
            enroll,
        )
    };
    apply(&trial, true, caps);
    let sockets: Vec<_> = routers.iter().map(|r| r.respond(None)).collect();
    trial.driver.start_transfer(&trial.task()).expect("start");
    let worker = std::thread::spawn(move || {
        for (index, router) in routers.iter().enumerate() {
            let candidate = (index + 1 == routers.len()).then_some(&seed);
            assert_eq!(router.respond(candidate), sockets[index]);
            if caps.contains(Listen) {
                // The independently revocable port announcement obtains
                // a separate token, even for the same public topic.
                assert_eq!(router.respond(candidate), sockets[index]);
            }
        }
        (seed, sockets)
    });
    transfer::wait_for_pieces(&trial, 0..16);
    let (peer, sockets) = worker.join().expect("authorized query");
    assert_eq!(peer.bytes(), 262144);
    assert_eq!(
        std::fs::read(&layout::payloads(&trial.directory, 1)[0]).expect("read"),
        peer::payload()
    );
    apply(&trial, false, caps);
    for socket in sockets {
        let _rebound = UdpSocket::bind(socket).expect("discovery fully closed");
    }
    trial.driver.close().expect("close");
    peer.finish();
}

#[test]
fn isolated_wan_a_read_only_dht_socket_is_the_only_source_of_a_public_download() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    transfer_from(vec![Router::new(LOCAL.into())], None, Peer::seed());
    eprintln!("ITO_LINK dht_download=passed");
}

#[test]
fn isolated_wan_a_private_ipv4_interface_contacts_only_the_public_read_only_router() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let mut router = Router::new(LOCAL.into());
    router.source = Ipv4Addr::new(192, 168, 253, 1).into();
    transfer_from(vec![router], None, Peer::seed());
    eprintln!("ITO_LINK dht_nat=passed");
}

#[test]
fn isolated_wan_ipv6_dht_transfers_alone_and_alongside_an_empty_ipv4_table() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let index = std::fs::read_to_string("/sys/class/net/lo/ifindex").expect("isolated link");
    let interface = index.trim().parse().expect("interface index");
    let single = ListenerConfig::new_ipv6(peer::LOCAL6, interface, inbound::port()).expect("IPv6");
    transfer_from(
        vec![Router::new(peer::LOCAL6.into())],
        Some(single),
        Peer::seed6(),
    );
    let dual = ListenerConfig::new(LOCAL, interface, inbound::port())
        .expect("IPv4")
        .with_ipv6(peer::LOCAL6)
        .expect("dual");
    transfer_from(
        vec![Router::new(LOCAL.into()), Router::new(peer::LOCAL6.into())],
        Some(dual),
        Peer::seed6(),
    );
    eprintln!("ITO_LINK dht_ipv6=passed");
}
