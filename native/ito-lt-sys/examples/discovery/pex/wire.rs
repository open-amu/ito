//! An isolated peer offers untrusted compact hints, including duplicates.
//! It cannot trigger a direct connection or enable additional extensions.

use crate::wait;
use ito_lt_sys::Bencode;
use std::{
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    time::Duration,
};

pub(super) fn accept(listener: &TcpListener) -> TcpStream {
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

pub(super) fn negotiate(stream: &mut TcpStream, port: u16) -> Option<u8> {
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
            let names = crate::node::field(handshake, b"m").expect("extensions");
            assert!(crate::node::field(names, b"ut_holepunch").is_none());
            return crate::node::field(names, b"ut_pex")
                .and_then(Bencode::integer)
                .map(|message| u8::try_from(message).expect("one-byte ID"));
        }
    }
    panic!("missing extended handshake");
}

pub(super) fn renegotiate(stream: &mut TcpStream, id: u8) {
    send(stream, 0, format!("d1:md6:ut_pexi{id}eee").as_bytes());
}

pub(super) fn offer(stream: &mut TcpStream, message: u8, next: SocketAddr) {
    let mut frame = b"d5:added".to_vec();
    match next {
        SocketAddr::V4(address) => {
            frame.extend_from_slice(b"24:\x7f\0\0\x01\x40\x01\x0c\0\0\x01\0\x50");
            for _ in 0..2 {
                frame.extend_from_slice(&address.ip().octets());
                frame.extend_from_slice(&address.port().to_be_bytes());
            }
            frame.extend_from_slice(b"7:added.f4:\0\0\0\0e");
        }
        SocketAddr::V6(address) => {
            frame.extend_from_slice(b"6:\x7f\0\0\x01\x40\x016:added636:");
            for _ in 0..2 {
                frame.extend_from_slice(&address.ip().octets());
                frame.extend_from_slice(&address.port().to_be_bytes());
            }
            frame.extend_from_slice(b"8:added6.f2:\0\0e");
        }
    }
    send(stream, message, &frame);
}
