//! Exercise every framing and decoding boundary using in-memory responses.
//! The parser must not rely on TCP segmentation or treat binary IDs as text.

use super::*;
use crate::PeerFamilies;
use crate::tests::sample;
use ito_ports::network::{
    TrackerEvent,
    TrackerProtocol::{Http, Https},
};
use std::net::SocketAddr;

#[cfg(target_os = "linux")]
#[test]
fn a_pending_first_hop_observes_withdrawal_before_its_tcp_timeout() {
    use std::{
        cell::Cell,
        net::{Ipv4Addr, TcpListener},
        time::Duration,
    };

    // Linux admits one queued client with backlog zero. Leave it queued
    // so the next handshake cannot finish before the grant is withdrawn.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("listener");
    rustix::net::listen(&listener, 0).expect("bounded backlog");
    let local = listener.local_addr().expect("port");
    let _queued = TcpStream::connect_timeout(&local, Duration::from_secs(2)).expect("fill queue");
    let mut request = sample(Http);
    request.proxy = Some(ito_ports::network::ProxyEndpoint::new(local.port()).expect("proxy"));
    let origin = Endpoint::parse("http://tracker.invalid", Http).expect("origin");
    let grant = Cell::new(true);
    let current = || grant.replace(false);
    let deadline = Deadline::new(Duration::from_secs(2), &current).expect("budget");
    let destination = SocketAddrV4::new(Ipv4Addr::new(8, 8, 8, 8), 80);
    let result = announce(&origin, destination, &request, &deadline, None);
    assert_eq!(result.err(), Some(TrackerError::Cancelled));
}

#[test]
fn accepting_ipv6_candidates_does_not_publish_a_local_address_to_the_tracker() {
    for protocol in [Http, Https] {
        let endpoint = if protocol == Http {
            "http://tracker.invalid/announce"
        } else {
            "https://tracker.invalid/announce"
        };
        let origin = Endpoint::parse(endpoint, protocol).expect("origin");
        let mut input = sample(protocol);
        input.port = std::num::NonZeroU16::new(6881);
        let original = request::encode(&origin, &input).expect("IPv4");
        assert!(!original.contains("ipv6="));
        for families in [PeerFamilies::Ipv6, PeerFamilies::Dual] {
            input.families = families;
            assert_eq!(request::encode(&origin, &input).expect("request"), original);
        }
    }
}

#[test]
fn equivalent_request_targets_produce_the_same_bytes_but_personal_queries_stay_distinct() {
    let bytes = |url| {
        let origin = Endpoint::parse(url, Http).expect("origin");
        request::encode(&origin, &sample(Http)).expect("request")
    };
    let first = bytes("http://host.invalid/?opaque=One");
    assert!(first == bytes("HTTP://host.invalid?opaque=One"));
    assert!(first == bytes("http://host.invalid/?opaque=One&"));
    assert!(first != bytes("http://host.invalid/?opaque=one"));
    assert!(bytes("http://host.invalid") == bytes("http://host.invalid/?"));
}

#[test]
fn byte_exact_requests_keep_the_original_query_and_default_to_port_zero() {
    for (url, path) in [
        ("http://host.invalid", "/?"),
        ("http://host.invalid?token=Ab%2Bc", "/?token=Ab%2Bc&"),
        ("http://host.invalid/key?x=abc?", "/key?x=abc?&"),
        ("http://host.invalid/key?x=abc&", "/key?x=abc&"),
        ("http://host.invalid/key?", "/key?"),
    ] {
        let origin = Endpoint::parse(url, Http).expect("origin");
        let mut input = sample(Http);
        let wire = request::encode(&origin, &input).expect("request");
        assert!(wire.starts_with(&format!("GET {path}info_hash={}&peer_id={}&port=0&uploaded=11&downloaded=8589934592&left=87&key=1A2B3C4D&numwant=16&compact=1&no_peer_id=1&event=started HTTP/1.1\r\nHost: host.invalid\r\n", "%A5".repeat(20), "%2F".repeat(20))));
        assert!(wire.ends_with("Connection: close\r\n\r\n"));
        input.event = TrackerEvent::Update;
        assert!(
            !request::encode(&origin, &input)
                .expect("update")
                .contains("event=")
        );
        for (event, key) in [
            (TrackerEvent::Completed, "completed"),
            (TrackerEvent::Stopped, "stopped"),
        ] {
            input.event = event;
            assert!(
                request::encode(&origin, &input)
                    .expect("event")
                    .contains(&format!("&event={key} "))
            );
        }
    }
}

#[test]
fn both_web_transports_publish_the_transfer_port_exactly_once() {
    for (protocol, url) in [
        (Http, "http://tracker.invalid:6881/announce"),
        (Https, "https://tracker.invalid:6881/announce"),
    ] {
        let origin = Endpoint::parse(url, protocol).expect("origin");
        for port in [0, 1024, 51413, u16::MAX] {
            let mut input = sample(protocol);
            input.port = std::num::NonZeroU16::new(port);
            let wire = request::encode(&origin, &input).expect("request");
            assert_eq!(wire.matches("&port=").count(), 1);
            assert!(wire.contains(&format!("&port={port}&uploaded=")));
        }
    }
}

#[test]
fn fixed_close_and_chunk_framing_survive_individual_byte_reads() {
    for message in [
        "HTTP/1.0 200 OK\r\n\r\nhello",
        "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello",
        "HTTP/1.1 200 OK\r\ntransfer-ENCODING: Chunked\r\n\r\n3\r\nhel\r\n2\r\nlo\r\n0\r\n\r\n",
    ] {
        let mut reader = BufReader::with_capacity(1, message.as_bytes());
        assert_eq!(framing::read(&mut reader).expect("decoded"), b"hello");
    }
}

#[test]
fn redirects_and_ambiguous_or_unbounded_messages_are_never_followed() {
    let mut redirect = &b"HTTP/1.1 302 Found\r\nLocation: http://third.invalid/secret\r\n\r\n"[..];
    assert_eq!(framing::read(&mut redirect), Err(TrackerError::Forbidden));
    for invalid in [
        "Content-Length: 4\r\n\r\nabc",
        "Content-Length: 3\r\ncontent-length: 3\r\n\r\nabc",
        "Content-Length: 3\r\nTransfer-Encoding: chunked\r\n\r\nabc",
        "Transfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\nabc",
        "Transfer-Encoding: gzip\r\n\r\nabc",
        "Content-Encoding: gzip\r\n\r\nabc",
        " Transfer-Encoding: bad\r\n\r\nabc",
        "Transfer-Encoding: chunked\r\n\r\n2\r\nab0\r\n\r\n",
        "Transfer-Encoding: chunked\r\n\r\n1;ext\r\na\r\n0\r\n\r\n",
        "Transfer-Encoding: chunked\r\n\r\n0\r\nInjected: x\r\n\r\n",
    ] {
        let message = format!("HTTP/1.1 200 OK\r\n{invalid}");
        assert_eq!(
            framing::read(&mut message.as_bytes()),
            Err(TrackerError::Malformed)
        );
    }
}

#[test]
fn header_body_and_chunk_budgets_are_inclusive() {
    for extra in 0..=1 {
        let header = "HTTP/1.1 200 OK\r\nX-Test: ";
        let fill = "x".repeat(8192 - header.len() - 4 + extra);
        let length = MAX_BODY + extra;
        let payload = "e".repeat(length);
        let chunks = "1\r\nx\r\n".repeat(512 + extra);
        for text in [
            format!("{header}{fill}\r\n\r\n"),
            format!("HTTP/1.0 200 OK\r\n\r\n{payload}"),
            format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{payload}"),
            format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{length:x}\r\n{payload}\r\n0\r\n\r\n"
            ),
            format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{chunks}0\r\n\r\n"),
        ] {
            assert_eq!(
                framing::read(&mut text.as_bytes()).err(),
                (extra != 0).then_some(TrackerError::Limit)
            );
        }
    }
}

#[test]
fn compact_and_expanded_responses_filter_addresses_without_lookup_and_respect_minimums() {
    let compact = b"d8:intervali2e12:min intervali90e5:peers24:\x7f\0\0\x01\x10\0\x08\x08\x08\x08\x04\0\x08\x08\x08\x08\x04\0\x01\x01\x01\x01\x03\xffe";
    let expanded = b"d5:peersld2:ip10:host.local4:porti6500eed2:ip7:8.8.8.84:porti1024eed4:porti65535e2:ip7:1.1.1.1ee12:min intervali90e8:intervali10ee";
    for bytes in [compact.as_slice(), expanded] {
        let response = bencode::parse(bytes, 1, PeerFamilies::Ipv4).expect("reply");
        assert_eq!(response.interval, 90);
        assert_eq!(response.peers, [SocketAddr::from(([8, 8, 8, 8], 1024))]);
    }
    let expanded =
        bencode::parse(expanded, 2, PeerFamilies::Ipv4).expect("both legitimate addresses");
    assert_eq!(expanded.peers[1].port(), 65535);
}

#[test]
fn malformed_bencode_and_duplicate_keys_do_not_expose_a_partial_reply() {
    let reply = b"d8:intervali1800e5:peers0:e";
    for end in 0..reply.len() {
        assert_eq!(
            bencode::parse(&reply[..end], 1, PeerFamilies::Ipv4).err(),
            Some(TrackerError::Malformed)
        );
    }
    for raw in [
        "de",
        "d8:intervali00e5:peers0:e",
        "d8:intervali0e5:peers0:e",
        "d8:intervali1e5:peers1:xe",
        "d8:intervali1e5:peers0:ex",
        "d8:intervali10e5:peers0:5:peers0:e",
        "d8:intervali15e5:peers0:1:zi-0ee",
        "d8:intervali80e5:peersld2:ip7:8.8.8.84:porti065536eeee",
        "d8:intervali12e5:peers99999999999999999999999999:e",
    ] {
        assert_eq!(
            bencode::parse(raw.as_bytes(), 20, PeerFamilies::Ipv4).err(),
            Some(TrackerError::Malformed)
        );
    }
    assert_eq!(
        bencode::parse(b"d14:failure reason6:secrete", 1, PeerFamilies::Ipv4).err(),
        Some(TrackerError::Rejected)
    );
}

#[test]
fn hidden_extensions_consume_their_full_budgets() {
    for extra in 0..=1 {
        let nested = format!("{}{}", "l".repeat(15 + extra), "e".repeat(15 + extra));
        let many = format!("l{}e", "0:".repeat(4087 + extra)); // 6 root tokens + key + list pair
        for text in [
            format!("d8:intervali60e5:peers0:1:z{nested}e"),
            format!("d8:intervali60e5:peers0:1:z{many}e"),
        ] {
            assert_eq!(
                bencode::parse(text.as_bytes(), 1, PeerFamilies::Ipv4).err(),
                (extra != 0).then_some(TrackerError::Limit)
            );
        }
    }
}
