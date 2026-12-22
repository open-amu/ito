//! Answer only this fixture's transaction. Return one valid endpoint,
//! a duplicate, a private address and a privileged port.
use super::{LOCAL, TOPIC, wait};
use ito_lt_sys::{Bencode, DiscoverySession};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::Duration;

pub(super) struct Node(UdpSocket);

pub(super) fn field<'a>(dictionary: Bencode<'a>, key: &[u8]) -> Option<Bencode<'a>> {
    dictionary
        .dictionary()?
        .find_map(|(name, value)| (name == key).then_some(value))
}

impl Node {
    pub(super) fn new() -> Self {
        let socket = UdpSocket::bind((LOCAL, 0)).expect("fixture");
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("bounded wait");
        Self(socket)
    }

    pub(super) fn address(&self) -> SocketAddrV4 {
        SocketAddrV4::new(LOCAL, self.0.local_addr().expect("bound").port())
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
        assert_eq!(origin, (LOCAL, port).into());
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
        let mut response = b"d1:rd2:id20:NNNNNNNNNNNNNNNNNNNN5:nodes0:5:token6:issued".to_vec();
        if let Some(count) = count {
            response.extend_from_slice(b"6:valuesl");
            for index in 0..count {
                response.extend_from_slice(b"6:\x0c\0\0\x01");
                response.extend_from_slice(
                    &(16385 + u16::try_from(index).expect("index")).to_be_bytes(),
                );
            }
            response.push(b'e');
        } else if transfer == Some(0) {
            response.extend_from_slice(b"6:valuesl");
            for peer in [
                [12, 0, 0, 1, 64, 1],
                [12, 0, 0, 1, 64, 1],
                [127, 0, 0, 1, 64, 1],
                [12, 0, 0, 1, 0, 80],
            ] {
                response.extend_from_slice(b"6:");
                response.extend_from_slice(&peer);
            }
            response.push(b'e');
        }
        response.extend_from_slice(b"e1:t");
        response.extend_from_slice(tx);
        response.extend_from_slice(b"1:y1:re");
        self.0.send_to(&response, origin).expect("reply");
    }

    pub(super) fn denied_sender(&self, port: u16, session: &DiscoverySession) {
        let private = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("denied address");
        let before = session.status().expect("before");
        private
            .send_to(
                b"d1:ad2:id20:QQQQQQQQQQQQQQQQQQQQe1:q4:ping1:t2:xx1:y1:qe",
                (LOCAL, port),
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
