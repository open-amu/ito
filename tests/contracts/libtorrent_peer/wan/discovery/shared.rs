//! One isolated router for distinct public swarms. Each seed accepts only
//! one connection, keeping its first block pending until the test releases it.

use super::*;
use ito_ports::{network::NetworkConnections, sources::ContentId};
use std::{
    io::ErrorKind,
    sync::mpsc::{Receiver, SyncSender, TryRecvError},
};

struct Download {
    trial: Trial<()>,
    storage: Profile,
    topic: [u8; 20],
}

#[test]
fn a_transaction_prefix_in_the_node_id_cannot_redirect_a_reply() {
    let mut bytes = b"d1:ad2:bsi1e2:id20:1:t16:trapped!1234569:info_hash20:ABCDEFGHIJKLMNOPQRST\
        e1:q9:get_peers2:roi1e1:t16:acceptedaccepted1:v4:LT\x02\x0f1:y1:qe"
        .to_vec();
    let request = get_peers(&bytes).expect("read-only bootstrap");
    assert_eq!(&request.node, b"1:t16:trapped!123456");
    assert_eq!(&request.topic, b"ABCDEFGHIJKLMNOPQRST");
    assert_eq!(&request.transaction, b"acceptedaccepted");
    assert!(get_peers(&bytes[..bytes.len() - 1]).is_none());
    bytes.push(b'e');
    assert!(get_peers(&bytes).is_none());
}

fn download(config: &DiscoveryConfig, name: u8) -> Download {
    let mut metadata = peer::metainfo();
    let key = b"4:name1:";
    let offset = metadata
        .windows(key.len())
        .position(|v| v == key)
        .expect("name")
        + key.len();
    assert_eq!(metadata[offset], b'x');
    metadata[offset] = name;
    let (info, _) = ito_libtorrent::sources::Metainfo::extract(&metadata).expect("public v1");
    let ContentId::V1(topic) = info.metainfo_bytes().content_id() else {
        panic!("not v1");
    };
    let (storage, id) = profile::create_with_metainfo(&[], metadata.clone());
    let trial = profile::attach_registered(
        &storage.database.path(),
        storage._workspace.path(),
        id,
        |host, session, task| {
            Libtorrent::with_trackers(
                session,
                host.history,
                task.download(),
                ManifestId::new(71).expect("manifest"),
                metadata,
                64,
            )
            .expect("public registration")
        },
        |driver| driver.with_discovery(config.clone()).expect("share"),
    );
    Download {
        trial,
        storage,
        topic,
    }
}

// Count physical sockets, including any idle duplicate that sent no queries.
// The isolated runner exposes only lo and runs the WAN cases serially.
fn ports(bootstrap: SocketAddr) -> Vec<u16> {
    let local = format!("{:08X}:", u32::from_ne_bytes(LOCAL.octets()));
    std::fs::read_to_string("/proc/net/udp")
        .expect("namespace UDP table")
        .lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().nth(1)?.strip_prefix(&local))
        .map(|hex| u16::from_str_radix(hex, 16).expect("UDP port"))
        .filter(|&port| port != bootstrap.port())
        .collect()
}

fn query(router: &UdpSocket, origin: SocketAddr, download: &Download) -> Lookup {
    let t = &download.trial;
    t.driver.start_transfer(&t.task()).expect("start lookup");
    let mut packet = [0; 1501];
    let (n, address) = poll("shared get_peers", || {
        t.driver.pump(t.binding).expect("lookup");
        match router.recv_from(&mut packet) {
            Ok(packet) => Some(packet),
            Err(error) if error.kind() == ErrorKind::WouldBlock => None,
            Err(error) => panic!("lookup failed: {error}"),
        }
    });
    assert_eq!(address, origin);
    let lookup = get_peers(&packet[..n]).expect("read-only query");
    assert_eq!(lookup.topic, download.topic);
    lookup
}

fn answer(router: &UdpSocket, origin: SocketAddr, transaction: &[u8], port: u16) {
    let mut reply =
        b"d1:rd2:id20:NNNNNNNNNNNNNNNNNNNN5:nodes0:5:token6:issued6:valuesl6:\x0b\0\0\x01".to_vec();
    reply.extend(port.to_be_bytes());
    reply.extend(format!("ee1:t{}:", transaction.len()).as_bytes());
    reply.extend(transaction);
    reply.extend(b"1:y1:re");
    assert_eq!(router.send_to(&reply, origin).expect("answer"), reply.len());
}

type Held = (SyncSender<()>, Receiver<()>, Peer);

fn wait_for_requests(downloads: &[Download], held: &[Held]) {
    assert_eq!(downloads.len(), held.len());
    let mut pending: Vec<_> = downloads.iter().zip(held).collect();
    poll("DHT seeds received first requests", || {
        pending.retain(|(t, (_, requested, seed))| {
            t.trial.driver.pump(t.trial.binding).expect("connect");
            assert_eq!(seed.bytes(), 0);
            match requested.try_recv() {
                Ok(()) => false,
                Err(TryRecvError::Empty) => true,
                Err(TryRecvError::Disconnected) => panic!("seed exited before first request"),
            }
        });
        pending.is_empty().then_some(())
    });
}

fn finish(t: &Trial<()>, (release, _, peer): Held, expected: ito_libtorrent::DhtStatus) -> Peer {
    let physical = cut::read(t, &cut::action(t));
    assert!(physical.dht_authorized);
    assert_eq!(
        t.driver.pump(t.binding).expect("observe discovery").dht,
        Some(expected)
    );
    // The first request is still held. Retiring this source's retry
    // candidates must preserve that exact TCP and the original grant.
    assert_eq!(cut::read(t, &physical.action), physical);
    assert!(!peer.disconnected());
    assert_eq!(
        physical.connections,
        NetworkConnections {
            tcp_out: 1,
            ipv4: 1,
            dht: 1,
            ..Default::default()
        }
    );
    release.send(()).expect("existing TCP request");
    transfer::wait_for_pieces(t, 0..16);
    assert_eq!(
        std::fs::read(&layout::payloads(&t.directory, 1)[0]).expect("download"),
        peer::payload()
    );
    peer
}

fn withdraw(t: &Trial<()>) {
    let prior = cut::action(t);
    apply(t, false, [OutboundTcp, Dht].into());
    let closed = cut::action(t);
    assert!(closed.sequence > prior.sequence);
    t.driver.apply_network(&prior);
    t.driver.apply_network(&prior);
    let readback = cut::read(t, &closed);
    assert_eq!(readback.actual, NetworkSettings::CLOSED);
    assert!(!readback.dht_authorized);
    assert_eq!(readback.connections, NetworkConnections::default());
}

fn retire(download: Download, peer: Peer) {
    withdraw(&download.trial);
    profile::owned(download.storage, download.trial).retire();
    assert_eq!(peer.finish(), peer::payload().len());
}

#[test]
fn isolated_wan_eight_downloads_share_one_dht_and_a_ninth_reuses_it_after_withdrawal() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let router = Router::new(LOCAL.into());
    let bootstrap = router.bootstrap;
    use ito_libtorrent::DhtStatus::{Active, Failed, Waiting};
    let config = DiscoveryConfig::pending();
    let SocketAddr::V4(node4) = bootstrap else {
        panic!("IPv4 router")
    };
    let count = ito_domain::Session::MAX_DOWNLOADS.get();
    let mut downloads: Vec<_> = (0..count).map(|i| download(&config, b'a' + i)).collect();
    let caps = [OutboundTcp, Dht].into();
    assert!(ports(bootstrap).is_empty());
    apply(&downloads[0].trial, true, caps);
    let first = &downloads[0].trial;
    let permission = cut::action(first);
    assert!(cut::read(first, &permission).dht_authorized);
    assert_eq!(
        first.driver.pump(first.binding).expect("waiting").dht,
        Some(Waiting)
    );
    assert!(ports(bootstrap).is_empty());
    config
        .update(&[(LOCAL.into(), &[node4.into()])])
        .expect("bootstrap");
    let origin = router.respond(None);
    let router = router.socket;
    router.set_nonblocking(true).expect("poll router");
    for download in &downloads[1..] {
        apply(&download.trial, true, caps);
    }
    assert_eq!(ports(bootstrap), [origin.port()], "one IPv4 DHT socket");
    let queries: Vec<_> = downloads
        .iter()
        .map(|t| query(&router, origin, t))
        .collect();
    let node = queries[0].node;
    assert!(queries.iter().all(|q| q.node == node));
    assert!(
        queries
            .windows(2)
            .all(|ids| ids[0].transaction[..4] < ids[1].transaction[..4])
    );
    // Reply out of order before waiting on any TCP socket. Every writer
    // must consume only the proposal for its own info hash.
    let mut held: Vec<_> = downloads
        .iter()
        .map(|t| Peer::topic_seed(t.topic))
        .collect();
    for (lookup, (_, _, seed)) in queries.iter().zip(&held).rev() {
        answer(&router, origin, &lookup.transaction, seed.port());
    }
    wait_for_requests(&downloads, &held);
    let eighth = downloads.pop().expect("eighth");
    let complete = finish(&eighth.trial, held.pop().expect("eighth request"), Active);
    retire(eighth, complete);
    assert_eq!(ports(bootstrap), [origin.port()]);

    let ninth = download(&config, b'a' + count);
    apply(&ninth.trial, true, caps);
    let lookup = query(&router, origin, &ninth);
    assert_eq!(lookup.node, node);
    let cancelled = lookup.transaction;
    // The router disappears with one lookup unanswered. Seven different
    // seeds must still deliver the requested bytes on their original TCPs.
    drop(router);
    let finished: Vec<_> = downloads
        .iter()
        .zip(held)
        .map(|(t, peer)| finish(&t.trial, peer, Active))
        .collect();
    withdraw(&ninth.trial);
    assert_eq!(ports(bootstrap), [origin.port()]);
    let router = UdpSocket::bind(bootstrap).expect("router returns");
    router.set_nonblocking(true).expect("poll router");
    apply(&ninth.trial, true, caps);
    let lookup = query(&router, origin, &ninth);
    assert_eq!(lookup.node, node);
    let current = lookup.transaction;
    assert_ne!(&cancelled[..4], &current[..4]);
    let trap = TcpListener::bind(("11.0.0.1", 0)).expect("stale suggestion");
    trap.set_nonblocking(true).expect("inspect backlog");
    let stale = trap.local_addr().expect("stale peer").port();
    let mut wrong = current;
    wrong[15] ^= 1;
    for id in [
        &cancelled[..],
        &cancelled,
        &current[..2],
        &current[..8],
        &wrong,
    ] {
        answer(&router, origin, id, stale);
    }
    let peer = Peer::topic_seed(ninth.topic);
    answer(&router, origin, &current, peer.2.port());
    answer(&router, origin, &current, stale);
    wait_for_requests(std::slice::from_ref(&ninth), std::slice::from_ref(&peer));
    let grant = cut::action(&ninth.trial);
    config
        .update(&[])
        .expect("drop UDP with TCP in flight");
    assert!(ports(bootstrap).is_empty());
    let missing = Ipv4Addr::new(100, 64, 1, 1);
    config
        .update(&[(missing.into(), &[node4.into()])])
        .expect("lost interface");
    let complete = finish(&ninth.trial, peer, Failed);
    assert_eq!(cut::action(&ninth.trial), grant);
    config
        .update(&[(LOCAL.into(), &[node4.into()])])
        .expect("new interface");
    let rebound = ports(bootstrap);
    assert_eq!(rebound.len(), 1);
    retire(ninth, complete);
    assert_eq!(ports(bootstrap), rebound);
    for (t, peer) in downloads.into_iter().zip(finished) {
        retire(t, peer);
    }
    assert_eq!(
        trap.accept().expect_err("no stale peer").kind(),
        ErrorKind::WouldBlock
    );
    assert!(ports(bootstrap).is_empty());
    let _closed = UdpSocket::bind((LOCAL, rebound[0])).expect("last grant released the socket");
    eprintln!("ITO_LINK shared_dht=passed");
}
