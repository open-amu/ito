//! Answer only this fixture's transaction. Return one valid endpoint,
//! a duplicate, a private address and a privileged port.
#[path = "node/revocation.rs"]
pub(super) mod revocation;

use super::{LOCAL, LOCAL6, TOPIC, wait};
use ito_lt_sys::{Bencode, DiscoverySession};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::Duration;

pub(super) struct Node(UdpSocket);

pub(super) fn field<'a>(dictionary: Bencode<'a>, key: &[u8]) -> Option<Bencode<'a>> {
    dictionary
        .dictionary()?
        .find_map(|(name, value)| (name == key).then_some(value))
}

impl Node {
    pub(super) fn new(local: IpAddr) -> Self {
        let socket = UdpSocket::bind((local, 0)).expect("fixture");
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("bounded wait");
        Self(socket)
    }

    pub(super) fn address(&self) -> SocketAddr {
        self.0.local_addr().expect("bound")
    }

    fn loopback(&self) -> IpAddr {
        match self.address() {
            SocketAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
            SocketAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
        }
    }

    pub(super) fn reply(&self, port: u16, query: &str, transfer: Option<u16>) {
        self.answer(port, query, transfer, None);
    }

    pub(super) fn candidates(&self, port: u16, count: usize) {
        self.answer(port, "get_peers", Some(0), Some(count));
    }

    fn answer(&self, port: u16, query: &str, transfer: Option<u16>, count: Option<usize>) {
        let mut bytes = [0; 1501];
        let (size, origin) = self.0.recv_from(&mut bytes).expect("expected datagram");
        assert!(size < bytes.len());
        let local = self.address().ip();
        assert_eq!(origin, (local, port).into());
        let message = Bencode::parse(&bytes[..size]).expect("KRPC");
        assert_eq!(
            field(message, b"q").and_then(Bencode::bytes),
            Some(query.as_bytes())
        );
        let args = field(message, b"a").expect("arguments");
        if let Some(transfer) = transfer {
            assert_eq!(
                field(args, b"info_hash").and_then(Bencode::bytes),
                Some(TOPIC.as_slice())
            );
            if transfer != 0 {
                assert_eq!(
                    field(args, b"port").and_then(Bencode::integer),
                    Some(i64::from(transfer))
                );
                assert!(field(args, b"implied_port").is_none());
                assert_eq!(
                    field(args, b"token").and_then(Bencode::bytes),
                    Some(b"issued".as_slice())
                );
            }
        }
        let tx = field(message, b"t").expect("transaction").encoded();
        let mut response = b"d1:rd2:id20:NNNNNNNNNNNNNNNNNNNN".to_vec();
        if local.is_ipv6() {
            response.extend_from_slice(b"6:nodes60:");
        } else {
            response.extend_from_slice(b"5:nodes0:");
        }
        response.extend_from_slice(b"5:token6:issued");
        if let Some(count) = count {
            response.extend_from_slice(b"6:valuesl");
            for index in 0..count {
                candidate(
                    &mut response,
                    local,
                    16385 + u16::try_from(index).expect("index"),
                );
            }
            response.push(b'e');
        } else if transfer == Some(0) {
            response.extend_from_slice(b"6:valuesl");
            let foreign = match local {
                IpAddr::V4(_) => LOCAL6.into(),
                IpAddr::V6(_) => LOCAL.into(),
            };
            for (ip, port) in [
                (local, 16385),
                (foreign, 16385),
                (local, 16385),
                (self.loopback(), 16385),
                (local, 80),
            ] {
                candidate(&mut response, ip, port);
            }
            response.push(b'e');
        }
        response.extend_from_slice(b"e1:t");
        response.extend_from_slice(tx);
        response.extend_from_slice(b"1:y1:re");
        self.0.send_to(&response, origin).expect("reply");
    }

    pub(super) fn denied_sender(&self, port: u16, session: &DiscoverySession) {
        let private = UdpSocket::bind((self.loopback(), 0)).expect("denied address");
        let before = session.status().expect("before");
        private
            .send_to(
                b"d1:ad2:id20:QQQQQQQQQQQQQQQQQQQQe1:q4:ping1:t2:xx1:y1:qe",
                (self.address().ip(), port),
            )
            .expect("local ping");
        wait(|| session.status().expect("after").dropped > before.dropped);
        assert_eq!(session.status().expect("sent").sent, before.sent);
        private.set_nonblocking(true).expect("nonblocking");
        assert_eq!(
            private.recv(&mut [0; 1500]).expect_err("no reply").kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    pub(super) fn quiet(&self) {
        self.0.set_nonblocking(true).expect("nonblocking");
        assert_eq!(
            self.0
                .recv(&mut [0; 1500])
                .expect_err("no pending requests")
                .kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

fn candidate(output: &mut Vec<u8>, ip: IpAddr, port: u16) {
    match ip {
        IpAddr::V4(ip) => {
            output.extend_from_slice(b"6:");
            output.extend_from_slice(&ip.octets());
        }
        IpAddr::V6(ip) => {
            output.extend_from_slice(b"18:");
            output.extend_from_slice(&ip.octets());
        }
    }
    output.extend_from_slice(&port.to_be_bytes());
}
