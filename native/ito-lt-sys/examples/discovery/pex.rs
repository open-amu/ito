//! A single authorized TCP peer supplies one further endpoint via BEP 11.
//! Merely seeing it on the wire never makes it a libtorrent candidate.

use super::{LOCAL, wait};
use ito_lt_sys::{
    Bencode, DiskRequest, NativeError, PeerAdmission, PeerOrigin, Priorities, TorrentSession,
    TorrentSlot, TrackerPolicy, Transport,
};
use std::{
    io::{ErrorKind, Read, Write},
    net::{SocketAddrV4, TcpListener, TcpStream},
    time::Duration,
};

const METADATA: &[u8] = b"d4:infod6:lengthi3e4:name1:x12:piece lengthi16384e6:pieces20:\
    \xa9\x99\x3e\x36\x47\x06\x81\x6a\xba\x3e\x25\x71\x78\x50\xc2\x6c\x9c\xd0\xd8\x9d\x65\x65";

fn peer() -> (TcpListener, SocketAddrV4) {
    let socket = TcpListener::bind((LOCAL, 0)).expect("local TCP");
    socket.set_nonblocking(true).expect("nonblocking");
    let address = SocketAddrV4::new(LOCAL, socket.local_addr().expect("local port").port());
    (socket, address)
}

fn accept(listener: &TcpListener) -> TcpStream {
    let mut connection = None;
    wait(|| match listener.accept() {
        Ok((stream, _)) => {
            connection = Some(stream);
            true
        }
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::WouldBlock);
            false
        }
    });
    let stream = connection.expect("connection");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .expect("write timeout");
    stream
}

fn send(stream: &mut TcpStream, message: u8, body: &[u8]) {
    let len = u32::try_from(body.len() + 2).expect("frame length");
    stream.write_all(&len.to_be_bytes()).expect("length");
    stream.write_all(&[20, message]).expect("extension");
    stream.write_all(body).expect("body");
}

fn negotiate(stream: &mut TcpStream, port: u16) -> Option<u8> {
    let mut hello = [0; 68];
    stream.read_exact(&mut hello).expect("handshake");
    assert_eq!(&hello[..20], b"\x13BitTorrent protocol");
    assert_ne!(hello[25] & 16, 0);
    hello[20..28].fill(0);
    hello[25] = 16;
    hello[48..].fill(b'X');
    stream.write_all(&hello).expect("handshake");
    send(
        stream,
        0,
        format!("d1:md12:ut_holepunchi4e6:ut_pexi9ee1:pi{port}ee").as_bytes(),
    );
    for _ in 0..16 {
        let mut length = [0; 4];
        stream.read_exact(&mut length).expect("length");
        let length = u32::from_be_bytes(length);
        assert!(length <= 4096);
        let mut bytes = vec![0; length as usize];
        stream.read_exact(&mut bytes).expect("extended message");
        if let Some(payload) = bytes.strip_prefix(&[20, 0]) {
            let handshake = Bencode::parse(payload).expect("extension list");
            let names = super::node::field(handshake, b"m").expect("extensions");
            assert!(super::node::field(names, b"ut_holepunch").is_none());
            return super::node::field(names, b"ut_pex")
                .and_then(Bencode::integer)
                .map(|id| u8::try_from(id).expect("one-byte ID"));
        }
    }
    panic!("missing extended handshake");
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

fn transfer(pex: bool) -> TorrentSession {
    let mut owner = TorrentSlot::reserve_trackers(128)
        .expect("reserve")
        .load(METADATA)
        .expect("public metadata");
    let policy = TrackerPolicy {
        http: true,
        pex,
        ..TrackerPolicy::default()
    };
    owner
        .configure_trackers(
            Transport::outbound_tcp(4, 1 << 20, 1 << 20).expect("limits"),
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
    let mut owner = transfer(pex);
    let (source, address) = peer();
    let (target, next) = peer();
    assert!(owner.connect_peers(PeerOrigin::Http, &[address]) == Ok(PeerAdmission::Accepted));
    let mut stream = accept(&source);
    let id = negotiate(&mut stream, address.port());
    assert_eq!(id.is_some(), pex);
    let mut frame = b"d5:added24:".to_vec();
    frame.extend_from_slice(b"\x7f\0\0\x01\x40\x01\x0c\0\0\x01\0\x50");
    for _ in 0..2 {
        frame.extend_from_slice(&next.ip().octets());
        frame.extend_from_slice(&next.port().to_be_bytes());
    }
    frame.extend_from_slice(b"7:added.f4:\0\0\0\0e");
    send(&mut stream, id.unwrap_or(87), &frame);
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
        let route = owner.inspect_route().expect("source only");
        assert_eq!((route.http, route.pex), (1, 0));
        assert_eq!(
            target.accept().expect_err("no implicit dial").kind(),
            ErrorKind::WouldBlock
        );
        assert!(owner.connect_peers(PeerOrigin::Pex, &[next]) == Ok(PeerAdmission::Accepted));
        let _second = accept(&target);
        let route = owner.inspect_route().expect("approved target");
        assert_eq!((route.http, route.pex), (1, 1));
    } else {
        assert_eq!(owner.poll_pex(), Err(NativeError::Invalid));
        assert_eq!(
            owner.connect_peers(PeerOrigin::Pex, &[next]).err(),
            Some(NativeError::Invalid)
        );
    }
    owner
        .configure_trackers(Transport::CLOSED, TrackerPolicy::default())
        .expect("revoke");
    assert_eq!(owner.poll_pex(), Err(NativeError::Invalid));
    let closed = owner.inspect_route().expect("closed");
    assert_eq!((closed.http, closed.pex), (0, 0));
    assert!(!closed.policy.pex);
    owner.close().expect("join");
}
