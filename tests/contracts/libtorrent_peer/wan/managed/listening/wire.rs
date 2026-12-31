//! The HTTP station provides a candidate only when an outgoing connection
//! must account for the payload, including after a mapping failure.

use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    process::{Child, Command, Stdio},
};

pub(super) struct Http(TcpListener);

impl Http {
    pub(super) fn new() -> Self {
        let socket = TcpListener::bind(("12.0.0.1", 0)).expect("isolated station");
        socket.set_nonblocking(true).expect("inspect queue");
        Self(socket)
    }

    pub(super) fn url(&self) -> String {
        format!("http://{}/announce", self.0.local_addr().expect("station"))
    }

    pub(super) fn quiet(&self) {
        assert!(matches!(self.0.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
    }

    pub(super) fn request(&self, port: u16) -> TcpStream {
        let socket = poll("first listener announcement", || match self.0.accept() {
            Ok((socket, _)) => Some(socket),
            Err(e) if e.kind() == ErrorKind::WouldBlock => None,
            Err(_) => panic!("isolated accept failed"),
        });
        socket.set_nonblocking(false).expect("blocking request");
        socket.set_read_timeout(Some(WAIT)).expect("deadline");
        let mut reader = BufReader::new((&socket).take(8192));
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut headers).expect("headers"), 0);
        }
        let line = headers.lines().next().expect("announce");
        let hash = line
            .strip_prefix("GET /announce?info_hash=")
            .and_then(|rest| rest.split_once("&peer_id="))
            .expect("initial identity")
            .0;
        assert_eq!(hash.len(), peer::HASH.len() * 3);
        for (triplet, byte) in hash.as_bytes().as_chunks::<3>().0.iter().zip(peer::HASH) {
            assert!(triplet == format!("%{byte:02X}").as_bytes());
        }
        assert_eq!(line.matches("&port=").count(), 1);
        assert!(line.contains(&format!("&port={port}&uploaded=")));
        assert!(line.ends_with("&event=started HTTP/1.1"));
        socket
    }
}

pub(super) fn private(app: &ProfileClient, expected: u16) -> AddReceipt {
    let mut bytes = b"d13:announce-listl".to_vec();
    for (key, credential) in [
        ("ITO_WAN_TLS_PORT", "synthetic%2Fsealed"),
        ("ITO_WAN_TLS_SECOND", "secondary"),
    ] {
        let port: u16 = std::env::var(key)
            .expect("TLS origin")
            .parse()
            .expect("TLS port");
        let url = format!(
            "https://tracker.invalid:{port}/announce?passkey={credential}&fixture={expected}"
        );
        bytes.extend_from_slice(format!("l{}:{url}e", url.len()).as_bytes());
    }
    bytes.push(b'e');
    bytes.extend_from_slice(&peer::private()[1..]);
    add(app, &bytes)
}

struct Seed(Child);

impl Drop for Seed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn respond(mut socket: TcpStream, candidate: Option<[u8; 2]>) {
    let mut body = if let Some(port) = candidate {
        assert!(u16::from_be_bytes(port) >= 1024);
        let mut bytes = b"d8:intervali1800e5:peers6:".to_vec();
        bytes.extend([12, 0, 0, 1]);
        bytes.extend(port);
        bytes
    } else {
        b"d8:intervali1800e5:peers0:".to_vec()
    };
    body.push(b'e');
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .expect("HTTP status");
    socket.write_all(&body).expect("candidate list");
}

pub(super) fn transfer(route: Route, port: u16, request: Option<TcpStream>) {
    let mode = match route {
        Route::Tcp => "tcp4",
        Route::Utp => "utp4",
        Route::Outgoing => "outgoing",
        Route::Private => "private4",
    };
    // Load the lower-level seed as a module. This entry point checks the
    // managed fixture addresses and receives the same handshake gate.
    let script = concat!(
        "__name__ = 'managed_listener'\n",
        include_str!("../../inbound/utp.py"),
        "\n",
        include_str!("../../inbound/seed.py"),
        "\n",
        include_str!("seed.py")
    );
    let mut seed = Seed(
        Command::new("python3")
            .args(["-I", "-B", "-c", script, mode, &port.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("isolated peer"),
    );
    let mut signal = seed.0.stdout.take().expect("peer signals");
    if let Some(socket) = request {
        let candidate = if route == Route::Outgoing {
            let mut port = [0; 2];
            signal.read_exact(&mut port).expect("outbound target");
            Some(port)
        } else {
            None
        };
        respond(socket, candidate);
    }
    let mut ready = [0];
    signal.read_exact(&mut ready).expect("handshake");
    assert_eq!(ready, *b"H");
    seed.0
        .stdin
        .take()
        .expect("gate")
        .write_all(b"S")
        .expect("release peer");
    assert!(seed.0.wait().expect("peer completion").success());
}
