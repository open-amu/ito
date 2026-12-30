//! Negotiate only metadata, leaving the same non-FAST block exchange as
//! the WAN peer. The test owns one socket until the trial retires.

use super::super::{COUNT, HASH, PREFIX_PIECES, SIZE, metainfo};
use crate::{LoopbackPeer, Trial, poll};
use std::{
    io::{ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    time::Duration,
};

pub(super) struct Peer(TcpStream);

impl Peer {
    pub(super) fn connect() -> (Self, Trial) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("loopback");
        listener.set_nonblocking(true).expect("bounded accept");
        let port = listener.local_addr().expect("local").port();
        let magnet = format!(
            "magnet:?xt=urn:btih:{}",
            HASH.map(|b| format!("{b:02x}")).concat()
        );
        let trial = Trial::new(LoopbackPeer::new(port).expect("port"), magnet, 256);
        let mut peer = poll("magnet connection", || match listener.accept() {
            Ok((stream, _)) => Some(Self(stream)),
            Err(e) if e.kind() == ErrorKind::WouldBlock => None,
            Err(_) => panic!("accept failed"),
        });
        peer.0.set_nonblocking(false).expect("blocking reads");
        let limit = Some(Duration::from_secs(5));
        peer.0.set_read_timeout(limit).expect("read timeout");
        peer.0.set_write_timeout(limit).expect("write timeout");
        peer.0.set_nodelay(true).expect("no batching");
        peer.metadata();
        (peer, trial)
    }

    fn send(&mut self, body: &[u8]) {
        self.0
            .write_all(&(body.len() as u32).to_be_bytes())
            .expect("size");
        self.0.write_all(body).expect("send");
    }

    fn frame(&mut self) -> Vec<u8> {
        let mut size = [0; 4];
        self.0.read_exact(&mut size).expect("frame");
        let size = u32::from_be_bytes(size) as usize;
        assert!((1..=SIZE).contains(&size));
        let mut body = vec![0; size];
        self.0.read_exact(&mut body).expect("body");
        body
    }

    fn metadata(&mut self) {
        let mut hello = [0; 68];
        self.0.read_exact(&mut hello).expect("handshake");
        assert_eq!(&hello[..20], b"\x13BitTorrent protocol");
        assert_eq!(&hello[28..48], HASH);
        assert_ne!(hello[25] & 16, 0);
        hello[20..28].fill(0);
        hello[25] = 16;
        hello[48..].copy_from_slice(b"-ITEST0-abcdefghijkl");
        self.0.write_all(&hello).expect("handshake reply");
        let metadata = metainfo();
        let info = &metadata[7..metadata.len() - 1];
        let size = info.len();
        let bits = (u16::MAX << (COUNT - PREFIX_PIECES)).to_be_bytes();
        self.send(&[5, bits[0], bits[1]]);
        let depth = super::DEPTH;
        self.send(
            format!("\x14\0d1:md11:ut_metadatai1ee13:metadata_sizei{size}e4:reqqi{depth}ee")
                .as_bytes(),
        );
        let extensions = self.frame();
        assert!(extensions.starts_with(&[20, 0]));
        // The pinned client always advertises 2. Our own ID is 1.
        let key = b"11:ut_metadatai2e";
        assert!(extensions.windows(key.len()).any(|s| s == key));
        let request = self.frame();
        assert_eq!(request, b"\x14\x01d8:msg_typei0e5:piecei0ee");
        let mut reply =
            format!("\x14\x02d8:msg_typei1e5:piecei0e10:total_sizei{size}ee").into_bytes();
        reply.extend_from_slice(info);
        self.send(&reply);
        self.send(&[1]);
    }

    pub(super) fn offer(&mut self, index: usize) {
        self.send(&[4, 0, 0, 0, index as u8]);
    }

    pub(super) fn block(&mut self) -> (u8, usize) {
        loop {
            let frame = self.frame();
            match frame[0] {
                2..=5 | 20 => continue,
                6 | 8 => {
                    assert_eq!(frame.len(), 13);
                    let index = u32::from_be_bytes(frame[1..5].try_into().expect("index")) as usize;
                    assert_eq!(&frame[5..9], &[0; 4]);
                    assert_eq!(&frame[9..], &(SIZE as u32).to_be_bytes());
                    return (frame[0], index);
                }
                _ => panic!("unexpected peer message"),
            }
        }
    }

    pub(super) fn reply(&mut self, index: usize) {
        let mut body = vec![7, 0, 0, 0, index as u8, 0, 0, 0, 0];
        body.resize(9 + SIZE, b'A' + index as u8);
        self.send(&body);
    }
}
