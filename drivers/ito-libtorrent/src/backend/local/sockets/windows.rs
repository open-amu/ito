//! Check packet-info delivery and port sharing on loopback without using a LAN.

use super::*;
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

fn next(sockets: &Sockets, buffer: &mut [u8]) -> Option<(usize, SocketAddrV4)> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match sockets.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "missing loopback datagram");
                std::thread::yield_now();
            }
            result => return result.expect("receive"),
        }
    }
}

#[test]
fn shared_receivers_accept_complete_loopback_multicast_and_discard_truncation() {
    let local = Ipv4Addr::LOCALHOST;
    let interface = ito_lt_sys::MulticastV4::resolve(local).expect("loopback link");
    let sender = Sockets::open(local, interface).expect("first membership");
    let other = Sockets::open(local, interface).expect("shared membership");
    sender.verify(local).expect("sender interface");
    other.verify(local).expect("receiver interface");
    let mut buffer = [0; 8];
    sender.send(&[7; 128]).expect("oversize");
    sender.send(b"intact").expect("complete");
    for receiver in [&sender, &other] {
        assert_eq!(next(receiver, &mut buffer), None);
        let (size, source) = next(receiver, &mut buffer).expect("whole packet");
        assert_eq!(&buffer[..size], b"intact");
        assert_eq!(
            SocketAddr::V4(source),
            sender.sender.local_addr().expect("source")
        );
    }
    sender.leave(local).expect("first leave");
    other.leave(local).expect("second leave");
}
