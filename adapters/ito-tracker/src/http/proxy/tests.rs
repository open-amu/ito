//! Malformed frames cannot consume any tracker bytes or trigger an alternate
//! connection. The proxy receives only a literal numeric destination.

mod loopback;

use super::*;
use std::{io, net::Ipv4Addr};

#[derive(Default)]
struct Fragmented {
    sent: Vec<u8>,
    received: io::Cursor<Vec<u8>>,
}

impl Read for Fragmented {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        self.received.read(&mut output[..1])
    }
}

impl Write for Fragmented {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.sent.push(bytes[0]);
        Ok(1)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

const GREETING: [u8; 3] = [5, 1, 0];
const ACCEPT: [u8; 12] = [5, 0, 5, 0, 0, 1, 127, 0, 0, 1, 0, 0];

fn destination() -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::new(8, 8, 8, 8), 443)
}

fn exchange(input: &[u8]) -> (Result<()>, Fragmented) {
    reply(input, SourcePrivacy::Public)
}

fn reply(input: &[u8], privacy: SourcePrivacy) -> (Result<()>, Fragmented) {
    let endpoint = ProxyEndpoint::new(1080).expect("trusted endpoint");
    let mut wire = Fragmented {
        received: io::Cursor::new(input.to_vec()),
        ..Default::default()
    };
    let result = connect(
        &mut wire,
        endpoint.address().into(),
        endpoint,
        destination(),
        privacy,
    );
    (result, wire)
}

#[test]
fn a_different_first_hop_receives_nothing_even_if_it_is_another_local_proxy() {
    let expected = ProxyEndpoint::new(1080).expect("trusted");
    for other in ["127.0.0.1:1081", "127.0.0.2:1080", "[::1]:1080"] {
        let mut wire = Fragmented::default();
        let peer = other.parse().expect("fixture");
        assert_eq!(
            connect(
                &mut wire,
                peer,
                expected,
                destination(),
                SourcePrivacy::Public
            ),
            Err(TrackerError::Forbidden)
        );
        assert!(wire.sent.is_empty());
    }
}

#[test]
fn an_incomplete_or_invalid_proxy_reply_keeps_the_private_tracker_pinned() {
    let local = Err(TrackerError::RouteUnavailable);
    for reason in [4, 5] {
        let mut bytes = ACCEPT;
        bytes[3] = reason;
        for end in 0..bytes.len() {
            assert_eq!(reply(&bytes[..end], SourcePrivacy::Private).0, local);
        }
        for (index, value) in [(1, 2), (2, 4), (4, 1), (5, 3), (5, 4)] {
            let mut malformed = bytes;
            malformed[index] = value;
            assert_eq!(reply(&malformed, SourcePrivacy::Private).0, local);
        }
    }
}

#[test]
fn partial_reads_and_writes_commit_one_numeric_connect_and_leave_the_next_protocol_intact() {
    let mut bytes = ACCEPT.to_vec();
    bytes.extend(b"first origin byte");
    let (result, wire) = exchange(&bytes);
    assert_eq!(result, Ok(()));
    assert_eq!(wire.received.position(), 12);
    assert_eq!(wire.sent, [5, 1, 0, 5, 1, 0, 1, 8, 8, 8, 8, 1, 187]);
    for end in 0..ACCEPT.len() {
        assert_eq!(exchange(&bytes[..end]).0, Err(TrackerError::Malformed));
    }
}

#[test]
fn the_proxy_cannot_request_authentication_change_protocol_or_redirect_the_target() {
    for method in [[5, 2], [5, 255], [4, 0]] {
        let (result, wire) = exchange(&method);
        assert!(result.is_err());
        assert_eq!(wire.sent, GREETING);
    }
    for (index, value) in [(2, 4), (3, 9), (4, 1), (5, 3), (5, 4)] {
        let mut bytes = ACCEPT;
        bytes[index] = value;
        assert_eq!(exchange(&bytes).0, Err(TrackerError::Malformed));
    }
    for reason in 1..=8 {
        let mut bytes = ACCEPT;
        bytes[3] = reason;
        let expected = if reason == 2 {
            TrackerError::Forbidden
        } else {
            TrackerError::Unavailable
        };
        assert_eq!(exchange(&bytes).0, Err(expected));
    }
}
