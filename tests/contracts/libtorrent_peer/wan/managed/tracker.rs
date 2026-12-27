//! Leave every incoming connection queued until the test checks the
//! boundary. A short-lived connection must still fail the quiet check.

use super::{Peer, WAIT, poll};
use std::{
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
};

// The isolated runner serializes contracts and exposes only loopback.
// Inspect all active opens, including failed attempts on unknown ports.
pub(super) fn outbound() -> (u64, u64) {
    let counters = std::fs::read_to_string("/proc/net/snmp").expect("namespace counters");
    let counter = |protocol: &str, field: &str| {
        let mut rows = counters.lines().filter(|line| line.starts_with(protocol));
        let index = rows
            .next()
            .expect("header")
            .split_ascii_whitespace()
            .position(|name| name == field)
            .expect("counter name");
        rows.next()
            .expect("values")
            .split_ascii_whitespace()
            .nth(index)
            .expect("counter value")
            .parse::<u64>()
            .expect("numeric counter")
    };
    (
        counter("Tcp:", "ActiveOpens"),
        counter("Udp:", "OutDatagrams"),
    )
}

pub(super) struct Tracker(TcpListener);

impl Tracker {
    pub(super) fn new() -> Self {
        Self::bind(0)
    }

    pub(super) fn bind(port: u16) -> Self {
        let listener = TcpListener::bind(("11.0.0.1", port)).expect("isolated HTTP");
        listener.set_nonblocking(true).expect("observe queue");
        Self(listener)
    }

    pub(super) fn url(&self) -> String {
        format!("http://{}/announce", self.0.local_addr().expect("address"))
    }

    pub(super) fn quiet(&self) {
        assert!(matches!(self.0.accept(), Err(error) if error.kind() == ErrorKind::WouldBlock));
    }

    fn started(&self) -> (TcpStream, [u8; 20]) {
        let socket = poll("managed tracker request", || match self.0.accept() {
            Ok((socket, _)) => Some(socket),
            Err(error) if error.kind() == ErrorKind::WouldBlock => None,
            Err(_) => panic!("accept failed"),
        });
        socket.set_nonblocking(false).expect("read request");
        socket.set_read_timeout(Some(WAIT)).expect("deadline");
        let mut reader = BufReader::new((&socket).take(8192));
        let mut header = String::new();
        while !header.ends_with("\r\n\r\n") {
            assert!(reader.read_line(&mut header).expect("header") > 0);
        }
        let line = header.lines().next().expect("request line");
        assert!(line.starts_with("GET /announce?info_hash="));
        assert!(line.contains("&event=started "));
        let identity = line.split_once("&peer_id=").expect("wire identity").1;
        let announced = std::array::from_fn(|index| {
            let start = 3 * index;
            assert_eq!(identity.as_bytes()[start], b'%');
            u8::from_str_radix(&identity[start + 1..start + 3], 16).expect("escaped")
        });
        (socket, announced)
    }

    pub(super) fn answer(&self, seed: &Peer) -> [u8; 20] {
        let (mut socket, announced) = self.started();
        let mut body = b"d8:intervali30e5:peers6:".to_vec();
        body.extend([11, 0, 0, 1]);
        body.extend(seed.port().to_be_bytes());
        body.push(b'e');
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .expect("reply");
        socket.write_all(&body).expect("one candidate");
        announced
    }

    pub(super) fn silent(&self) -> Silent {
        let (socket, _) = self.started();
        socket.set_nonblocking(true).expect("check cancellation");
        Silent(socket)
    }
}

pub(super) struct Silent(TcpStream);

impl Silent {
    pub(super) fn pending(&self) {
        assert!(
            matches!(self.0.peek(&mut [0]), Err(error) if error.kind() == ErrorKind::WouldBlock)
        );
    }

    pub(super) fn withdrawn(&self) {
        self.0
            .set_nonblocking(false)
            .expect("wait for cancellation");
        assert_eq!((&self.0).read(&mut [0]).expect("orderly EOF"), 0);
    }
}
