//! The same endpoint can answer an old lookup after the exact same
//! topic has been granted again. Only the new traversal may produce peers.

use super::{Bencode, DiscoverySession, LOCAL, Node, TOPIC, candidate, field, wait};
use ito_lt_sys::NativeError;
use std::net::{SocketAddr, UdpSocket};

fn query(node: &Node, port: u16, topic: [u8; 20]) -> Vec<u8> {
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
    tx.to_vec()
}

fn respond(node: &Node, port: u16, tx: &[u8], peer: u16) {
    let mut reply = b"d1:rd2:id20:NNNNNNNNNNNNNNNNNNNN5:nodes0:6:valuesl".to_vec();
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
    let mut owner = DiscoverySession::new(LOCAL.into(), &[node.address()], true).expect("open");
    let port = owner.status().expect("socket").port;
    node.reply(port, "get_peers", None);
    wait(|| owner.status().expect("bootstrap").bootstrapped);
    let first = owner.lookup(TOPIC).expect("initial query");
    let old = query(&node, port, TOPIC);
    let sibling = [42; 20];
    let other = owner.lookup(sibling).expect("unaffected query");
    let live = query(&node, port, sibling);
    owner.release(first).expect("revoke");
    let second = owner.lookup(TOPIC).expect("same topic");
    let new = query(&node, port, TOPIC);
    assert_ne!(old, new);
    assert_eq!(owner.release(first), Err(NativeError::Stale));
    respond(&node, port, &old, 16001);
    respond(&node, port, &old, 16002);
    respond(&node, port, &new[..2], 16003);
    // A new owner can get the same local port and restart its serials.
    // Even the exact same first eight bytes must not consume its observer.
    let mut prior = new.clone();
    prior[15] ^= 1;
    respond(&node, port, &prior, 16008);
    respond(&node, port, &new[..8], 16009);
    respond(&node, port, &live, 16004);
    respond(&node, port, &new, 16005);
    respond(&node, port, &new, 16006);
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
    let barrier = query(&node, port, sibling);
    respond(&node, port, &barrier, 16007);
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
