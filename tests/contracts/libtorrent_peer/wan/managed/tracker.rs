//! Leave every incoming connection queued until the test checks the
//! boundary. A short-lived connection must still fail the quiet check.

use super::{Peer, WAIT, poll};
use std::{
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
};

// The isolated runner serializes contracts and exposes only loopback.
// Inspect all active opens, including failed attempts on unknown ports.
pub(in crate::wan) fn outbound() -> (u64, u64) {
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

    fn request(&self, started: bool) -> Option<(TcpStream, [u8; 20])> {
        let socket = match self.0.accept() {
            Ok((socket, _)) => socket,
            Err(error) if error.kind() == ErrorKind::WouldBlock => return None,
            Err(_) => panic!("accept failed"),
        };
        socket.set_nonblocking(false).expect("read request");
        socket.set_read_timeout(Some(WAIT)).expect("deadline");
        let mut reader = BufReader::new((&socket).take(8192));
        let mut header = String::new();
        while !header.ends_with("\r\n\r\n") {
            if reader.read_line(&mut header).expect("header") == 0 {
                assert!(header.is_empty(), "partial announce");
                return None;
            }
        }
        let line = header.lines().next().expect("request line");
        assert!(line.starts_with("GET /announce?info_hash="));
        if started {
            assert!(line.contains("&event=started "));
        } else {
            assert!(!line.contains("&event="), "expected a regular update");
        }
        let identity = line.split_once("&peer_id=").expect("wire identity").1;
        let announced = std::array::from_fn(|index| {
            let start = 3 * index;
            assert_eq!(identity.as_bytes()[start], b'%');
            u8::from_str_radix(&identity[start + 1..start + 3], 16).expect("escaped")
        });
        Some((socket, announced))
    }

    pub(super) fn answer(&self, seed: &Peer) -> [u8; 20] {
        self.answer_port(seed.port())
    }

    pub(super) fn answer_port(&self, port: u16) -> [u8; 20] {
        let request = poll("managed tracker request", || self.request(true));
        Self::respond(port, request, b"d8:intervali30e5:peers6:".to_vec())
    }

    pub(super) fn start_long(&self, seed: &Peer, minimum: u32) -> [u8; 20] {
        let request = poll("initial tracker request", || self.request(true));
        let timing = format!("d8:intervali1800e12:min intervali{minimum}e5:peers6:");
        Self::respond(seed.port(), request, timing.into_bytes())
    }

    pub(super) fn update(&self, seed: &Peer) -> [u8; 20] {
        let begin = std::time::Instant::now();
        let request = poll("new route request", || {
            assert!(begin.elapsed() < WAIT, "missing tracker request");
            self.request(false)
        });
        Self::respond(seed.port(), request, b"d8:intervali1800e5:peers6:".to_vec())
    }

    fn respond(
        port: u16,
        (mut socket, announced): (TcpStream, [u8; 20]),
        mut body: Vec<u8>,
    ) -> [u8; 20] {
        body.extend([11, 0, 0, 1]);
        body.extend(port.to_be_bytes());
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

    pub(super) fn silent_group(stations: &[Self; 4]) -> [Silent; 4] {
        // Activation of a sibling can supersede an earlier grant. Count
        // only complete requests still waiting together, before any of
        // the four 45-second deadlines could have expired.
        let start = std::time::Instant::now();
        let mut active: [Option<Silent>; 4] = std::array::from_fn(|_| None);
        poll("four simultaneous announcements", || {
            for (slot, tracker) in active.iter_mut().zip(stations) {
                if slot.as_ref().is_none_or(|socket| !socket.pending()) {
                    *slot = tracker.request(true).map(|(socket, _)| {
                        socket.set_nonblocking(true).expect("check cancellation");
                        Silent(socket)
                    });
                }
            }
            assert!(start.elapsed() < 2 * WAIT, "announcements never overlapped");
            active
                .iter()
                .all(|slot| slot.as_ref().is_some_and(Silent::pending))
                .then_some(())
        });
        active.map(|slot| slot.expect("outstanding announce"))
    }
}

pub(super) struct Silent(TcpStream);

impl Silent {
    fn pending(&self) -> bool {
        match self.0.peek(&mut [0]) {
            Ok(0) => false,
            Err(error) if error.kind() == ErrorKind::WouldBlock => true,
            other => panic!("unexpected data on silent connection: {other:?}"),
        }
    }

    pub(super) fn withdrawn(&self) {
        self.0
            .set_nonblocking(false)
            .expect("wait for cancellation");
        assert_eq!((&self.0).read(&mut [0]).expect("orderly EOF"), 0);
    }
}
