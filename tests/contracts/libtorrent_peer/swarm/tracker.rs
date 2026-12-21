//! A private tracker process answers exactly one swarm. The caller gets
//! only compact loopback endpoints, never metainfo or seed directories.

use super::{LoopbackSwarm, poll};
use std::{
    env,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    time::Duration,
};
use tempfile::TempDir;

const HASH: &str = "ITO_SWARM_HASH";
const PORTS: &str = "ITO_SWARM_SEEDS";
const TEST: &str = "swarm::tracker::announcements_are_scoped_to_the_authorized_ports";

pub(super) fn info_hash(magnet: &str) -> [u8; 20] {
    // A hybrid magnet carries v1 first. A v2-only announcement truncates
    // its SHA-256 digest after the multihash algorithm and length.
    let topic = magnet
        .strip_prefix("magnet:?xt=urn:btih:")
        .or_else(|| magnet.strip_prefix("magnet:?xt=urn:btmh:1220"))
        .expect("fixture topic");
    std::array::from_fn(|i| u8::from_str_radix(&topic[2 * i..2 * i + 2], 16).expect("byte"))
}

fn serve(stream: TcpStream, expected: &[u8; 20], body: &[u8]) -> bool {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    let mut request = BufReader::new(stream.take(4096));
    let mut line = String::new();
    if request.read_line(&mut line).expect("request") == 0 {
        // The owner uses a final empty loopback connection for shutdown.
        return false;
    }
    let fields = line
        .strip_prefix("GET /announce?")
        .expect("announce")
        .split_ascii_whitespace()
        .next()
        .expect("query");
    assert!(fields.split('&').any(|p| p == "compact=1"));
    let encoded = fields
        .split('&')
        .find_map(|p| p.strip_prefix("info_hash="))
        .expect("topic");
    let mut actual = Vec::new();
    let mut bytes = encoded.bytes();
    while let Some(b) = bytes.next() {
        actual.push(if b == b'%' {
            let mut nibble = || {
                char::from(bytes.next().expect("byte"))
                    .to_digit(16)
                    .expect("hex")
            };
            (16 * nibble() + nibble()) as u8
        } else {
            b
        });
    }
    assert_eq!(&actual[..], expected);
    loop {
        line.clear();
        assert!(request.read_line(&mut line).expect("header") > 0);
        if line == "\r\n" {
            break;
        }
    }
    let mut reply = request.into_inner().into_inner();
    write!(
        reply,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .expect("headers");
    reply.write_all(body).expect("peer list");
    true
}

fn worker(magnet: &str) {
    let hash = info_hash(magnet);
    let ports: Vec<u16> = env::var(PORTS)
        .expect("ports")
        .split(',')
        .map(|s| s.parse().expect("port"))
        .collect();
    let mut body = format!("d8:intervali30e5:peers{}:", ports.len() * 6).into_bytes();
    for port in ports {
        body.extend(Ipv4Addr::LOCALHOST.octets());
        body.extend(port.to_be_bytes());
    }
    body.push(b'e');
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("tracker listener");
    println!(
        "\nTRACKER {}",
        socket.local_addr().expect("tracker address").port()
    );
    std::io::stdout().flush().expect("port ready");
    let mut served = 0;
    for incoming in socket.incoming() {
        if !serve(incoming.expect("loopback request"), &hash, &body) {
            break;
        }
        served += 1;
    }
    assert!(served > 0, "the host never queried the tracker");
}

pub(super) struct Tracker {
    child: Child,
    pub(super) port: u16,
    _workspace: TempDir,
}

impl Tracker {
    pub(super) fn launch(magnet: &str, ports: &[u16]) -> Self {
        let workspace = tempfile::tempdir().expect("private tracker");
        let mut child = Command::new(env::current_exe().expect("tracker executable"))
            .current_dir(workspace.path())
            .args(["--exact", TEST, "--nocapture"])
            .env(HASH, magnet)
            .env(
                PORTS,
                ports
                    .iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("tracker");
        // Keep the read end until exit, including libtest's final summary.
        let port = BufReader::new(child.stdout.as_mut().expect("pipe"))
            .lines()
            .find_map(|line| {
                line.expect("message")
                    .strip_prefix("TRACKER ")
                    .map(|port| port.parse().expect("TCP port"))
            })
            .expect("ready");
        Self {
            child,
            port,
            _workspace: workspace,
        }
    }

    pub(super) fn close(mut self) {
        drop(TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).expect("close tracker"));
        let status = poll("tracker exit", || {
            self.child.try_wait().expect("tracker status")
        });
        assert!(status.success(), "tracker exited with {status}");
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        ito_contracts::crash::reap(&mut self.child);
    }
}

#[test]
fn announcements_are_scoped_to_the_authorized_ports() {
    if let Ok(magnet) = env::var(HASH) {
        return worker(&magnet);
    }
    let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";
    let hash = info_hash(magnet);
    let tracker = Tracker::launch(magnet, &[5001, 5002]);
    assert!(LoopbackSwarm::announce(tracker.port, &[5001, 5002], hash, 1, 1).is_ok());
    assert!(matches!(
        LoopbackSwarm::announce(tracker.port, &[5001], hash, 1, 1),
        Err(ito_libtorrent::DriverError::Unauthorized)
    ));
    tracker.close();
}
