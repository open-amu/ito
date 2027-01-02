//! A single authorized TCP peer supplies one further endpoint via BEP 11.
//! Merely seeing it on the wire never makes it a libtorrent candidate.

#[path = "pex/wire.rs"]
mod wire;

use super::{LOCAL, LOCAL6, wait};
use ito_lt_sys::{
    DiskRequest, ListenerPolicy, NativeError, PeerAdmission, PeerOrigin, Priorities,
    TorrentSession, TorrentSlot, TrackerPolicy, Transport,
};
use std::{
    io::ErrorKind,
    net::{IpAddr, SocketAddr, TcpListener, UdpSocket},
};

const METADATA: &[u8] = b"d4:infod6:lengthi3e4:name1:x12:piece lengthi16384e6:pieces20:\
    \xa9\x99\x3e\x36\x47\x06\x81\x6a\xba\x3e\x25\x71\x78\x50\xc2\x6c\x9c\xd0\xd8\x9d\x65\x65";

fn peer(ip: IpAddr) -> (TcpListener, SocketAddr) {
    let socket = TcpListener::bind((ip, 0)).expect("local TCP");
    socket.set_nonblocking(true).expect("nonblocking");
    let address = socket.local_addr().expect("local port");
    (socket, address)
}

// A dual-stack listener needs the same port on both TCP and UDP sockets.
// Only fixture allocation may choose another port on conflict.
fn available_endpoint(primary: IpAddr) -> SocketAddr {
    for _ in 0..16 {
        let (_tcp, endpoint) = peer(primary);
        let Ok(_udp) = UdpSocket::bind(endpoint) else {
            continue;
        };
        if primary.is_ipv6() {
            return endpoint;
        }
        let second = (LOCAL6, endpoint.port());
        if let (Ok(_tcp6), Ok(_udp6)) = (TcpListener::bind(second), UdpSocket::bind(second)) {
            return endpoint;
        }
    }
    panic!("no joint TCP and UDP port");
}

fn listener(primary: IpAddr) -> ListenerPolicy {
    let index = std::fs::read_to_string("/sys/class/net/lo/ifindex").expect("isolated link");
    let interface = index.trim().parse().expect("loopback index");
    ListenerPolicy {
        endpoint: available_endpoint(primary),
        interface,
        additional_ipv6: primary.is_ipv4().then_some(LOCAL6),
        prefix: None,
        utp: false,
        outbound_tcp: true,
    }
}

fn idle(owner: &mut TorrentSession, expected: Priorities) {
    wait(|| {
        owner
            .service(|request| {
                assert!(matches!(request, DiskRequest::Flush));
                Ok::<_, ()>(())
            })
            .expect("service");
        let state = owner.inspect().expect("status");
        state.idle && state.priorities == expected
    });
}

fn transfer(pex: bool, listener: Option<ListenerPolicy>) -> TorrentSession {
    let mut owner = TorrentSlot::reserve_trackers(128)
        .expect("reserve")
        .load(METADATA)
        .expect("public metadata");
    let policy = TrackerPolicy {
        http: true,
        pex,
        listener,
        ..TrackerPolicy::default()
    };
    owner
        .configure_trackers(
            Transport::outbound_tcp(4, Some(1 << 20), Some(1 << 20)).expect("limits"),
            policy,
        )
        .expect("grant");
    idle(&mut owner, Priorities::Unset);
    owner.select(&[true]).expect("select");
    idle(&mut owner, Priorities::Confirmed);
    owner.start_transfer().expect("start");
    owner
}

pub(super) fn exercise(pex: bool) {
    let v4 = IpAddr::V4(LOCAL);
    let v6 = IpAddr::V6(LOCAL6);
    exercise_pair(pex, v4, v4);
    exercise_pair(pex, v4, v6);
    exercise_pair(pex, v6, v6);
}

fn exercise_pair(pex: bool, seed: IpAddr, candidate: IpAddr) {
    let (source, address) = peer(seed);
    let (target, next) = peer(candidate);
    let grant = candidate.is_ipv6().then(|| listener(seed));
    let mut owner = transfer(pex, grant);
    assert!(owner.connect_peers(PeerOrigin::Http, &[address]) == Ok(PeerAdmission::Accepted));
    let mut stream = wire::accept(&source);
    assert_eq!(owner.swarm().expect("before handshake").pex_peers, 0);
    let message = wire::negotiate(&mut stream, address.port());
    assert_eq!(message.is_some(), pex);
    // The offer fences this duplicate negotiation on the same stream.
    wire::renegotiate(&mut stream, 9);
    wire::offer(&mut stream, message.unwrap_or(87), next);
    if pex {
        wait(|| {
            let peers = owner.poll_pex().expect("suggestions");
            if peers.is_empty() {
                return false;
            }
            assert_eq!(peers, [next]);
            true
        });
        assert!(owner.poll_pex().expect("consumed once").is_empty());
        assert_eq!(owner.swarm().expect("single source").pex_peers, 1);
        for (id, expected) in [(0, 0), (17, 1)] {
            wire::renegotiate(&mut stream, id);
            wait(|| {
                let status = owner.swarm().expect("renegotiated");
                assert_eq!(status.plaintext_peers, 1, "lost the original TCP peer");
                status.pex_peers == expected
            });
        }
        let route = owner.inspect_route().expect("source only");
        assert_eq!((route.http, route.pex), (1, 0));
        assert_eq!(
            target.accept().expect_err("no implicit dial").kind(),
            ErrorKind::WouldBlock
        );
        assert!(owner.connect_peers(PeerOrigin::Pex, &[next]) == Ok(PeerAdmission::Accepted));
        let _second = wire::accept(&target);
        let route = owner.inspect_route().expect("approved target");
        assert_eq!((route.http, route.pex), (1, 1));
        assert_eq!(
            route.counts.ipv6,
            u32::from(seed.is_ipv6()) + u32::from(candidate.is_ipv6())
        );
        assert!(route.policy.listener == grant);
        owner
            .discard_candidates(PeerOrigin::Pex)
            .expect("retire PEX retries");
        let retained = owner.inspect_route().expect("live peers");
        assert_eq!((retained.http, retained.pex), (1, 1));
        assert!(retained.policy == route.policy);
        if grant.is_none() {
            drop(stream);
            wait(|| owner.swarm().expect("disconnected").pex_peers == 0);
        }
    } else {
        assert_eq!(owner.swarm().expect("no grant").pex_peers, 0);
        assert_eq!(owner.poll_pex(), Err(NativeError::Invalid));
        assert_eq!(
            owner.discard_candidates(PeerOrigin::Pex),
            Err(NativeError::Invalid)
        );
        assert_eq!(
            owner.connect_peers(PeerOrigin::Pex, &[next]).err(),
            Some(NativeError::Invalid)
        );
    }
    owner
        .configure_trackers(Transport::CLOSED, TrackerPolicy::default())
        .expect("revoke");
    assert_eq!(owner.poll_pex(), Err(NativeError::Invalid));
    assert_eq!(owner.swarm().expect("revoked").pex_peers, 0);
    let closed = owner.inspect_route().expect("closed");
    assert_eq!((closed.http, closed.pex), (0, 0));
    assert!(!closed.policy.pex && closed.policy.listener.is_none());
    assert_eq!(closed.counts.ipv6, 0);
    owner.close().expect("join");
}
