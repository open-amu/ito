//! A connected pair of loopback sockets exercises the real wire protocol.
//! Only the clock moves manually. No test discovers or contacts a router.

mod authority;
mod lifecycle;
mod loss;
mod probe;

use super::{MappingGrant, MappingStatus, NatPmp};
use std::{
    net::{Ipv4Addr, UdpSocket},
    num::NonZeroU32,
    time::{Duration, Instant},
};

const TCP: u8 = 2;
const UDP: u8 = 1;
const STREAM: u16 = 6881;
const DATAGRAM: u16 = 6882;

fn grant(udp: bool) -> MappingGrant {
    MappingGrant::new(
        Ipv4Addr::new(192, 168, 1, 1),
        Ipv4Addr::new(192, 168, 1, 2),
        NonZeroU32::MIN,
        STREAM,
        udp.then_some(DATAGRAM),
    )
    .expect("synthetic authorization")
}

fn sockets() -> (UdpSocket, UdpSocket) {
    let local = || UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("loopback");
    let client = local();
    let gateway = local();
    client
        .connect(gateway.local_addr().expect("router port"))
        .expect("connected client");
    gateway
        .connect(client.local_addr().expect("client port"))
        .expect("connected gateway");
    gateway
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("bounded receive");
    client.set_nonblocking(true).expect("nonblocking");
    (client, gateway)
}

fn internal(protocol: u8) -> u16 {
    match protocol {
        TCP => STREAM,
        UDP => DATAGRAM,
        _ => panic!("unexpected protocol"),
    }
}

fn request(gateway: &UdpSocket, protocol: u8, suggested: u16) {
    let mut packet = [0; 13];
    assert_eq!(gateway.recv(&mut packet).expect("request"), 12);
    assert_eq!(packet[..4], [0, protocol, 0, 0]);
    assert_eq!(packet[4..6], internal(protocol).to_be_bytes());
    assert_eq!(packet[6..8], suggested.to_be_bytes());
    let lifetime: u32 = if suggested == 0 { 0 } else { 7200 };
    assert_eq!(packet[8..12], lifetime.to_be_bytes());
}

fn response(protocol: u8, port: u16, seconds: u32, gateway_seconds: u32) -> [u8; 16] {
    let mut packet = [0; 16];
    packet[1] = protocol + 128;
    packet[4..8].copy_from_slice(&gateway_seconds.to_be_bytes());
    packet[8..10].copy_from_slice(&internal(protocol).to_be_bytes());
    packet[10..12].copy_from_slice(&port.to_be_bytes());
    packet[12..].copy_from_slice(&seconds.to_be_bytes());
    packet
}

struct Router {
    mapping: NatPmp,
    peer: UdpSocket,
    now: Instant,
}

impl Router {
    // Lease and cleanup tests start after the address check. Probe tests
    // exercise the complete attachment, including its first wire turn.
    fn new(udp: bool) -> Self {
        let mut router = Self::start(udp);
        router.mapping.phase = super::Phase::Granted;
        router
    }

    fn start(udp: bool) -> Self {
        let (client, peer) = sockets();
        let mapping = NatPmp::attached(grant(udp), client).expect("private test attachment");
        Self {
            mapping,
            peer,
            now: Instant::now(),
        }
    }

    fn check(&mut self) -> MappingStatus {
        self.mapping.check(Some(self.mapping.grant()), self.now)
    }

    fn expect(&self, protocol: u8, proposed: u16) {
        request(&self.peer, protocol, proposed);
    }

    fn reply(&mut self, packet: &[u8]) -> MappingStatus {
        self.peer.send(packet).expect("reply");
        let start = Instant::now();
        let mut pending = [0; 17];
        while self.mapping.socket.peek(&mut pending).is_err() {
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::yield_now();
        }
        self.check()
    }

    fn assign(&mut self, protocol: u8, port: u16, seconds: u32) -> MappingStatus {
        assert_eq!(self.check(), MappingStatus::Pending);
        self.expect(protocol, internal(protocol));
        self.reply(&response(protocol, port, seconds, 100))
    }

    fn deleted(&mut self, protocol: u8) -> MappingStatus {
        self.expect(protocol, 0);
        self.reply(&response(protocol, 0, 0, 130))
    }

    fn quiet(&self) {
        self.peer
            .set_nonblocking(true)
            .expect("check for unwanted requests");
        assert_eq!(
            self.peer
                .peek(&mut [0; 13])
                .expect_err("no extra packet")
                .kind(),
            std::io::ErrorKind::WouldBlock
        );
        self.peer.set_nonblocking(false).expect("restore timeout");
    }
}
