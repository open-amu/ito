//! The tracker socket must recheck its grant while waiting. Only the
//! isolated, lossless namespace injects the protocol's first lost packet.

use super::isolated;
use ito_ports::network::{Announce, TrackerError, TrackerEvent, TrackerProtocol};
use ito_tracker::Client;
use std::{
    io::{BufRead, BufReader, ErrorKind, Read},
    net::{TcpListener, UdpSocket},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

fn request(protocol: TrackerProtocol) -> Announce {
    Announce {
        privacy: ito_domain::SourcePrivacy::Public,
        families: ito_ports::network::PeerFamilies::Ipv4,
        port: None,
        proxy: None,
        protocol,
        info_hash: [0x11; 20],
        peer_id: [0x22; 20],
        key: 123,
        downloaded: 0,
        uploaded: 0,
        left: 16_384,
        event: TrackerEvent::Started,
        num_want: 16,
    }
}

#[test]
fn isolated_wan_revoking_a_silent_http_announce_closes_the_socket_before_timeout() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let listener = TcpListener::bind(("11.0.0.1", 0)).expect("isolated tracker");
    let endpoint = format!("http://{}/announce", listener.local_addr().expect("port"));
    listener.set_nonblocking(true).expect("bounded accept");
    let received = AtomicBool::new(false);
    thread::scope(|scope| {
        let call = scope.spawn(|| {
            let client = Client::new(Duration::from_secs(12)).expect("bounded client");
            let waiting = AtomicBool::new(false);
            let current = || {
                // Grant one more full read after the server gets the entire
                // request, then withdraw while it still withholds its response.
                !received.load(Ordering::Acquire) || !waiting.swap(true, Ordering::Relaxed)
            };
            client.announce(&endpoint, &request(TrackerProtocol::Http), &current)
        });
        let deadline = Instant::now() + Duration::from_secs(4);
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("tracker accept failed: {e}"),
            }
        };
        stream.set_nonblocking(false).expect("blocking reads");
        stream
            .set_read_timeout(Some(Duration::from_secs(4)))
            .expect("shorter than client timeout");
        let mut input = BufReader::new(stream.take(2048));
        let mut header = String::new();
        while !header.ends_with("\r\n\r\n") {
            assert!(input.read_line(&mut header).expect("request header") > 0);
        }
        assert!(header.starts_with("GET /announce?info_hash="));
        let started = Instant::now();
        received.store(true, Ordering::Release);
        assert_eq!(input.read(&mut [0]).expect("client shutdown"), 0);
        assert_eq!(
            call.join().expect("client thread").err(),
            Some(TrackerError::Cancelled)
        );
        super::measure("http_cancel", 0, started);
    });
}

#[test]
fn isolated_wan_losing_the_first_udp_connect_reuses_the_transaction_after_fifteen_seconds() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let tracker = UdpSocket::bind(("11.0.0.1", 0)).expect("isolated tracker");
    tracker
        .set_read_timeout(Some(Duration::from_secs(22)))
        .expect("bounded retry window");
    let endpoint = format!("udp://{}/announce", tracker.local_addr().expect("port"));
    thread::scope(|scope| {
        let start = Instant::now();
        let call = scope.spawn(|| {
            let client = Client::new(Duration::from_secs(25)).expect("one full retry");
            client.announce(&endpoint, &request(TrackerProtocol::Udp), &|| true)
        });
        let mut first = [0; 128];
        let (length, source) = tracker.recv_from(&mut first).expect("first request");
        assert_eq!(length, 16);
        assert_eq!(&first[..8], &0x0417_2710_1980_u64.to_be_bytes());
        assert_eq!(first[8..12], [0; 4]);
        // Deliberately drop the entire first request. No unrelated
        // notification prompts a retry.
        let mut retry = [0; 128];
        assert_eq!(
            tracker.recv_from(&mut retry).expect("retry"),
            (length, source)
        );
        assert!(start.elapsed() >= Duration::from_secs(15));
        assert_eq!(retry[..length], first[..length]);
        let mut connection = [0x33; 16];
        connection[..8].copy_from_slice(&retry[8..16]);
        tracker.send_to(&connection, source).expect("connection ID");
        let mut announce = [0; 128];
        assert_eq!(
            tracker.recv_from(&mut announce).expect("announce"),
            (98, source)
        );
        assert_eq!(announce[..8], connection[8..]);
        assert_eq!(announce[8..12], 1_u32.to_be_bytes());
        assert_ne!(announce[12..16], first[12..16]);
        let mut reply = [0; 20];
        reply[..8].copy_from_slice(&announce[8..16]);
        reply[8..12].copy_from_slice(&90_u32.to_be_bytes());
        tracker.send_to(&reply, source).expect("announce response");
        let result = call
            .join()
            .expect("client thread")
            .expect("successful retry");
        assert_eq!(result.interval, 90);
        assert!(result.peers.is_empty());
        super::measure("udp_retry", 0, start);
    });
}
