//! Fixed independent packet offsets protect counter ordering, transaction
//! attribution and request sizing. No unit test sends a datagram.

use super::*;
use crate::{MAX_TRACKER_PEERS, tests::sample};
use ito_ports::network::{TrackerEvent, TrackerProtocol::Udp};
use std::net::SocketAddr;

#[test]
fn each_message_has_a_separate_transaction_and_uses_network_byte_order() {
    assert_eq!(
        wire::connect(0x12345678),
        [
            0, 0, 4, 0x17, 0x27, 0x10, 0x19, 0x80, 0, 0, 0, 0, 0x12, 0x34, 0x56, 0x78
        ]
    );
    let mut request = sample(Udp);
    for (event, code) in [
        (TrackerEvent::Started, 2),
        (TrackerEvent::Update, 0),
        (TrackerEvent::Completed, 1),
        (TrackerEvent::Stopped, 3),
    ] {
        request.event = event;
        let packet = wire::announce(&request, "/announce", 0x90abcdef).expect("encoded");
        assert_eq!(packet.len(), 98);
        assert_eq!(&packet[8..16], &[0, 0, 0, 1, 0x90, 0xab, 0xcd, 0xef]);
        assert_eq!(&packet[16..36], &[0xa5; 20]);
        assert_eq!(&packet[36..56], &[0x2f; 20]);
        assert_eq!(&packet[56..64], &[0, 0, 0, 2, 0, 0, 0, 0]);
        assert_eq!(&packet[64..72], &87u64.to_be_bytes());
        assert_eq!(&packet[72..80], &11u64.to_be_bytes());
        assert_eq!(&packet[80..88], &[0, 0, 0, code, 0, 0, 0, 0]);
        assert_eq!(&packet[88..], &[0x1a, 0x2b, 0x3c, 0x4d, 0, 0, 0, 16, 0, 0]);
    }
}

#[test]
fn only_the_default_udp_targets_omit_url_data() {
    let packet = |target| wire::announce(&sample(Udp), target, 7).expect("announce");
    let default = packet("");
    assert!(default == packet("/announce"));
    assert!(default != packet("/"));
    assert!(default != packet("/Announce"));
    assert!(default != packet("/announce?opaque=One"));
}

#[test]
fn transfer_port_is_big_endian_and_never_displaces_url_data() {
    for port in [0, 1024, 51413, u16::MAX] {
        let mut request = sample(Udp);
        request.port = std::num::NonZeroU16::new(port);
        let packet = wire::announce(&request, "/x", 7).expect("encoded");
        assert_eq!(&packet[96..98], &port.to_be_bytes());
        assert_eq!(&packet[98..], b"\x02\x02/x");
    }
}

#[test]
fn a_route_uses_complete_urldata_options_or_fails_before_the_connect_exchange() {
    let request = sample(Udp);
    let path = format!("/{}", "a".repeat(255));
    let packet = wire::announce(&request, &path, 7).expect("two options");
    assert_eq!(&packet[98..100], &[2, 255]);
    assert_eq!(&packet[100..355], &path.as_bytes()[..255]);
    assert_eq!(&packet[355..], &[2, 1, b'a']);
    let largest = format!("/{}", "a".repeat(1091));
    assert_eq!(
        wire::announce(&request, &largest, 7)
            .expect("maximum")
            .len(),
        1200
    );
    assert_eq!(
        wire::announce(&request, &(largest + "b"), 7),
        Err(TrackerError::Limit)
    );
}

#[test]
fn wrong_transactions_cannot_satisfy_either_half_of_the_exchange() {
    let connect = wire::connect(7);
    let announce = wire::announce(&sample(Udp), "", 8).expect("request");
    let old = [0, 0, 0, 0, 0, 0, 0, 7];
    let current = [0, 0, 0, 1, 0, 0, 0, 8];
    assert_eq!(wire::matches(&connect, &old), Ok(true));
    assert_eq!(wire::matches(&announce, &old), Ok(false));
    assert_eq!(wire::matches(&connect, &current), Ok(false));
    assert_eq!(wire::matches(&announce, &current), Ok(true));
    assert_eq!(
        wire::matches(&announce, &current[..7]),
        Err(TrackerError::Malformed)
    );
    assert_eq!(
        wire::matches(&announce, &[0, 0, 0, 0, 0, 0, 0, 8]),
        Err(TrackerError::Malformed)
    );
    assert_eq!(
        wire::matches(&connect, &[0, 0, 0, 3, 0, 0, 0, 7]),
        Err(TrackerError::Rejected)
    );
    let mut oversized = current.to_vec();
    oversized.resize(wire::MAX_REPLY + 1, 0);
    assert_eq!(
        wire::matches(&announce, &oversized),
        Err(TrackerError::Limit)
    );
}

#[test]
fn reply_checks_lengths_and_preserves_long_intervals_before_offering_public_peers() {
    let mut response = vec![0; 12];
    for (seconds, expected) in [
        (1u32, 30),
        (30, 30),
        (90, 90),
        (86400, 86400),
        (86401, 86401),
        (u32::MAX, u32::MAX),
    ] {
        response[..4].copy_from_slice(&seconds.to_be_bytes());
        assert_eq!(
            wire::reply(&response, 2).expect("heartbeat").interval,
            expected
        );
    }
    response[..4].fill(0);
    assert_eq!(
        wire::reply(&response, 2).err(),
        Some(TrackerError::Malformed)
    );
    response[..4].copy_from_slice(&60u32.to_be_bytes());
    for n in 0..12 {
        assert_eq!(
            wire::reply(&response[..n], 2).err(),
            Some(TrackerError::Malformed)
        );
    }
    response.extend([127, 0, 0, 1, 0x10, 0, 8, 8, 8, 8, 0, 80]);
    response.extend([8, 8, 8, 8, 0x10, 0].repeat(MAX_TRACKER_PEERS - 2));
    let peers = wire::reply(&response, 2).expect("maximum").peers;
    assert_eq!(peers, [SocketAddr::from(([8, 8, 8, 8], 4096))]);
    response.push(0);
    assert_eq!(
        wire::reply(&response, 2).err(),
        Some(TrackerError::Malformed)
    );
    response.extend([0; 5]);
    assert_eq!(wire::reply(&response, 2).expect("surplus").peers, peers);
}

#[test]
fn a_large_datagram_retains_only_requested_peers_and_accounts_for_the_rest() {
    let request = wire::announce(&sample(Udp), "", 7).expect("request");
    let mut response = vec![0; 20];
    response[..8].copy_from_slice(&request[8..16]);
    response[8..12].copy_from_slice(&172800u32.to_be_bytes());
    // The first 128 peers are ineligible. A viable address still fits in
    // the requested candidate budget, even at the end of a full packet.
    let payload_limit = 65535 - 20 - 8;
    let records = (payload_limit - 20) / 6;
    response.extend([127, 0, 0, 1, 4, 0].repeat(records - 2));
    response.extend([8, 8, 8, 8, 4, 0, 1, 1, 1, 1, 4, 0]);
    assert_eq!(wire::matches(&request, &response), Ok(true));
    let reply = wire::reply(&response[8..], 1).expect("complete records");
    assert_eq!(reply.interval, 172800);
    assert_eq!(reply.peers, [SocketAddr::from(([8, 8, 8, 8], 1024))]);
    response.resize(payload_limit, 0);
    assert_eq!(wire::matches(&request, &response), Ok(true));
    assert_eq!(
        wire::reply(&response[8..], 1).err(),
        Some(TrackerError::Malformed)
    );
    response.push(0);
    assert_eq!(wire::matches(&request, &response), Err(TrackerError::Limit));
}
