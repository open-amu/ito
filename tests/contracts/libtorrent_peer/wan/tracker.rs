//! Real compact announce responses, each with just one eligible peer.
//! Each listener accepts just one request and retains only its peer identity.

use super::peer::{HASH, NEAR6, Peer};
use ito_ports::network::TrackerProtocol;
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, UdpSocket},
    thread::{self, JoinHandle},
    time::Duration,
};

const ADDRESS: &str = "11.0.0.1";
const WAIT: Duration = Duration::from_secs(15);

pub(super) struct Station {
    pub(super) url: String,
    pub(super) protocol: TrackerProtocol,
    id: JoinHandle<[u8; 20]>,
}

impl Station {
    pub(super) fn empty() -> Self {
        Self::respond(b"d8:intervali30e5:peers0:e".to_vec(), *HASH)
    }

    pub(super) fn http(peer: &Peer) -> Self {
        Self::http_topic(peer, *HASH)
    }

    pub(super) fn http_topic(peer: &Peer, topic: [u8; 20]) -> Self {
        let peers = compact(peer.port());
        let body = [b"d8:intervali30e5:peers12:".as_slice(), &peers, b"e"].concat();
        Self::respond(body, topic)
    }

    pub(super) fn http_peers6(peer: &Peer) -> Self {
        let mut body = b"d8:intervali30e6:peers618:".to_vec();
        body.extend(NEAR6.octets());
        body.extend(peer.port().to_be_bytes());
        body.push(b'e');
        Self::respond(body, *HASH)
    }

    fn respond(body: Vec<u8>, topic: [u8; 20]) -> Self {
        let server = TcpListener::bind((ADDRESS, 0)).expect("isolated HTTP");
        let port = server.local_addr().expect("HTTP").port();
        let url = format!("http://{ADDRESS}:{port}/announce?testkey=fixture");
        let id = thread::spawn(move || {
            let (mut socket, _) = server.accept().expect("local connection");
            socket.set_read_timeout(Some(WAIT)).expect("deadline");
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            reader.read_line(&mut line).expect("announce");
            assert!(line.contains("&event=started "));
            let (hash, wire) = line
                .strip_prefix("GET /announce?testkey=fixture&info_hash=")
                .expect("announce target")
                .split_once("&peer_id=")
                .expect("peer identity");
            assert_eq!(decode(hash), topic);
            let identity = decode(wire.split_once('&').expect("peer ID terminator").0);
            for header in reader.lines() {
                if header.expect("header").is_empty() {
                    break;
                }
            }
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .expect("HTTP headers");
            socket.write_all(&body).expect("HTTP body");
            identity
        });
        Self {
            url,
            id,
            protocol: TrackerProtocol::Http,
        }
    }

    pub(super) fn udp(peer: &Peer) -> Self {
        Self::udp_topic(peer, *HASH)
    }

    pub(super) fn udp_topic(peer: &Peer, topic: [u8; 20]) -> Self {
        let socket = UdpSocket::bind((ADDRESS, 0)).expect("isolated UDP");
        // This station is bound before the first download, kill and recheck.
        // Its protocol deadline starts only once the new writer makes contact.
        socket
            .set_read_timeout(Some(Duration::from_secs(90)))
            .expect("peer lifetime");
        let port = socket.local_addr().expect("UDP").port();
        let url = format!("udp://{ADDRESS}:{port}/announce");
        let compact = compact(peer.port());
        let id = thread::spawn(move || {
            let mut packet = [0; 2048];
            let (size, origin) = socket.recv_from(&mut packet).expect("connect");
            socket.set_read_timeout(Some(WAIT)).expect("deadline");
            assert_eq!(size, 16);
            assert_eq!(packet[8..12], [0; 4]);
            let id = 147u64.to_be_bytes();
            socket
                .send_to(&[&packet[8..16], &id].concat(), origin)
                .expect("cookie");
            let (size, other) = socket.recv_from(&mut packet).expect("announce");
            assert!(size >= 98);
            assert_eq!(other, origin);
            assert_eq!(packet[..8], id);
            assert_eq!(packet[8..12], 1u32.to_be_bytes());
            assert_eq!(packet[16..36], topic);
            assert_eq!(packet[80..84], 2u32.to_be_bytes());
            socket
                .send_to(
                    &[&packet[8..16], &30u32.to_be_bytes(), &[0; 8], &compact].concat(),
                    origin,
                )
                .expect("peers");
            packet[36..56].try_into().expect("identity")
        });
        Self {
            url,
            id,
            protocol: TrackerProtocol::Udp,
        }
    }

    pub(super) fn announced(self) {
        let identity = self
            .id
            .join()
            .expect("announce before the interrupted handshake");
        assert_eq!(&identity[..8], b"-IT0100-");
    }

    pub(super) fn check(self, peer: &Peer) {
        let announced = self.id.join().expect("station");
        assert_eq!(peer.peer_id(), Some(announced));
    }
}

fn decode(wire: &str) -> [u8; 20] {
    assert_eq!(wire.len(), 60);
    std::array::from_fn(|i| {
        let index = 3 * i;
        assert_eq!(wire.as_bytes()[index], b'%');
        u8::from_str_radix(&wire[index + 1..index + 3], 16).expect("escaped byte")
    })
}

fn compact(port: u16) -> Vec<u8> {
    [
        &[127, 0, 0, 1, 26, 225, 11, 0, 0, 1][..],
        &port.to_be_bytes(),
    ]
    .concat()
}
