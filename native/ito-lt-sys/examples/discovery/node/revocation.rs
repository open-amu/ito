//! The same endpoint can answer an old lookup after the exact same
//! topic has been granted again. Only the new traversal may produce peers.

use super::{Bencode, DiscoverySession, LOCAL, Node, TOPIC, candidate, field, wait};
use ito_lt_sys::NativeError;
use std::net::{SocketAddr, UdpSocket};

fn query(node: &Node, port: u16, topic: [u8; 20]) -> (Vec<u8>, [u8; 20]) {
    let mut packet = [0; 1501];
    let (size, from) = node.0.recv_from(&mut packet).expect("query");
    assert_eq!(from, (LOCAL, port).into());
    let message = Bencode::parse(&packet[..size]).expect("KRPC");
    let args = field(message, b"a").expect("arguments");
    assert_eq!(
        field(message, b"q").and_then(Bencode::bytes),
        Some(b"get_peers".as_slice())
    );
    assert_eq!(
        field(args, b"info_hash").and_then(Bencode::bytes),
        Some(topic.as_slice())
    );
    let tx = field(message, b"t")
        .and_then(Bencode::bytes)
        .expect("transaction");
    assert_eq!(tx.len(), 16);
    let id = field(args, b"id")
        .and_then(Bencode::bytes)
        .expect("node id")
        .try_into()
        .expect("20-byte node id");
    (tx.to_vec(), id)
}

fn respond(node: &Node, port: u16, tx: &[u8], peer: u16, vote: bool) {
    let mut reply = vec![b'd'];
    if vote {
        reply.extend_from_slice(b"2:ip4:");
        reply.extend_from_slice(&LOCAL.octets());
    }
    reply.extend_from_slice(b"1:rd2:id20:NNNNNNNNNNNNNNNNNNNN5:nodes0:6:valuesl");
    candidate(&mut reply, LOCAL.into(), peer);
    reply.extend_from_slice(b"ee1:t");
    reply.extend_from_slice(tx.len().to_string().as_bytes());
    reply.push(b':');
    reply.extend_from_slice(tx);
    reply.extend_from_slice(b"1:y1:re");
    node.0.send_to(&reply, (LOCAL, port)).expect("reply");
}

pub(crate) fn exercise() {
    let node = Node::new(LOCAL.into());
    let mut owner = DiscoverySession::new(
        LOCAL.into(),
        &[node.address()],
        ito_lt_sys::DiscoveryMode::ReadOnly,
    )
    .expect("open");
    let port = owner.status().expect("socket").port;
    node.reply(port, "get_peers", None);
    wait(|| owner.status().expect("bootstrap").bootstrapped);
    let first = owner.lookup(TOPIC).expect("initial query");
    let (old, _) = query(&node, port, TOPIC);
    let sibling = [42; 20];
    let other = owner.lookup(sibling).expect("unaffected query");
    let (live, _) = query(&node, port, sibling);
    owner.release(first).expect("revoke");
    let second = owner.lookup(TOPIC).expect("same topic");
    let (new, id) = query(&node, port, TOPIC);
    assert_ne!(old, new);
    assert_eq!(owner.release(first), Err(NativeError::Stale));
    respond(&node, port, &old, 16001, true);
    respond(&node, port, &old, 16002, false);
    respond(&node, port, &new[..2], 16003, false);
    // A new owner can get the same local port and restart its serials.
    // Even the exact same first eight bytes must not consume its observer.
    let mut prior = new.clone();
    prior[15] ^= 1;
    respond(&node, port, &prior, 16008, false);
    respond(&node, port, &new[..8], 16009, false);
    respond(&node, port, &live, 16004, false);
    respond(&node, port, &new, 16005, false);
    respond(&node, port, &new, 16006, true);
    let mut rows = Vec::new();
    wait(|| {
        while let Some(page) = owner.poll().expect("surviving socket") {
            rows.push((page.topic, page.peers));
        }
        rows.len() >= 2
    });
    rows.sort_unstable();
    assert_eq!(
        rows,
        [
            (sibling, vec![SocketAddr::new(LOCAL.into(), 16004)]),
            (TOPIC, vec![SocketAddr::new(LOCAL.into(), 16005)]),
        ]
    );
    // A separate successful transaction orders all preceding replies
    // without relying on a quiet interval or a timer.
    owner.release(other).expect("release sibling");
    let last = owner.lookup(sibling).expect("regrant");
    let (barrier, after) = query(&node, port, sibling);
    assert_eq!(id, after, "expired votes cannot change the live node id");
    respond(&node, port, &barrier, 16007, true);
    wait(|| {
        let Some(page) = owner.poll().expect("last answer") else {
            return false;
        };
        assert_eq!(page.topic, sibling);
        assert_eq!(page.peers, [SocketAddr::new(LOCAL.into(), 16007)]);
        true
    });
    assert!(owner.poll().expect("no late duplicates").is_none());
    owner.release(second).expect("release topic");
    owner.release(last).expect("last grant");
    assert_eq!(owner.status().expect("same socket").port, port);
    owner.close().expect("join");
    let _released = UdpSocket::bind((LOCAL, port)).expect("released socket");
}

pub(crate) fn announcements() {
    use ito_lt_sys::DiscoveryMode::Client;
    let node = Node::new(LOCAL.into());
    let mut owner = DiscoverySession::new(LOCAL.into(), &[node.address()], Client).expect("client");
    let status = owner.status().expect("readback");
    assert_eq!(status.mode, Client);
    let port = status.port;
    node.reply(port, "get_peers", None);
    wait(|| owner.status().expect("bootstrap").bootstrapped);
    let tcp = || std::net::TcpListener::bind((LOCAL, 0)).expect("listener");
    let (old, other) = (tcp(), tcp());
    let a = old.local_addr().expect("first").port();
    let b = other.local_addr().expect("second").port();
    let g = owner.announce(TOPIC, a).expect("first port");
    let (withdrawn, _) = query(&node, port, TOPIC);
    assert_eq!(owner.announce(TOPIC, a), Err(NativeError::Busy));
    let sibling = owner.announce(TOPIC, b).expect("same topic, second port");
    let (live, _) = query(&node, port, TOPIC);
    let separate = owner.lookup(TOPIC).expect("independent lookup");
    let (lookup, _) = query(&node, port, TOPIC);
    owner.release(g).expect("remove first");
    let current = owner.announce(TOPIC, a).expect("new grant");
    let (fresh, _) = query(&node, port, TOPIC);
    assert_eq!(owner.release(g), Err(NativeError::Stale));
    let token = |tx: &[u8]| {
        let mut r = b"d1:rd2:id20:NNNNNNNNNNNNNNNNNNNN5:nodes0:5:token6:issuede1:t16:".to_vec();
        r.extend_from_slice(tx);
        r.extend_from_slice(b"1:y1:re");
        node.0.send_to(&r, (LOCAL, port)).expect("token");
    };
    token(&withdrawn);
    token(&withdrawn);
    token(&live);
    node.reply(port, "announce_peer", Some(b));
    owner.release(sibling).expect("second withdrawn");
    token(&live);
    token(&fresh);
    node.reply(port, "announce_peer", Some(a));
    token(&fresh);
    respond(&node, port, &lookup, 16387, false);
    wait(|| {
        owner.poll().expect("live query").is_some_and(|page| {
            assert_eq!(page.topic, TOPIC);
            assert_eq!(page.peers, [SocketAddr::new(LOCAL.into(), 16387)]);
            true
        })
    });
    owner.release(current).expect("reused port");
    owner.release(separate).expect("query");
    owner.close().expect("join");
    node.quiet();
}
