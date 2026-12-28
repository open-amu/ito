//! Invalid endpoints do not discredit a complete announce. All records,
//! even beyond numwant, still consume body, token and framing budgets.

mod dual_stack;

use super::*;
use crate::MAX_TRACKER_PEERS;
use std::net::SocketAddr;

const GOOD: &str = "d2:ip7:8.8.8.84:porti1024ee";
const ALTERNATE: &str = "d2:ip7:1.1.1.14:porti1025ee";

#[test]
fn long_intervals_and_minimums_are_preserved_for_the_scheduler() {
    for (interval, minimum, expected) in [
        (86_401, 1, 86_401),
        (60, 172_800, 172_800),
        (u32::MAX, 90, u32::MAX),
    ] {
        let data = format!("d8:intervali{interval}e12:min intervali{minimum}e5:peersl{GOOD}ee");
        let reply = parse(data.as_bytes(), 1, PeerFamilies::Ipv4).expect("positive interval");
        assert_eq!(reply.interval, expected);
        assert_eq!(reply.min_interval, minimum);
        assert_eq!(reply.peers.len(), 1);
    }
    let overflow = b"d8:intervali18446744073709551616e5:peers0:e";
    assert_eq!(
        parse(overflow, 1, PeerFamilies::Ipv4)
            .expect("saturated interval")
            .interval,
        u32::MAX
    );
}

#[test]
fn out_of_range_missing_and_wrongly_typed_fields_skip_only_the_unusable_dictionary() {
    for invalid in [
        "d2:ip7:1.1.1.14:porti65536ee",
        "d2:ip7:1.1.1.14:porti-1ee",
        "d2:ip7:1.1.1.14:porti18446744073709551616ee",
        "d2:ip7:1.1.1.14:porti0ee",
        "d2:ip7:1.1.1.14:port4:1024e",
        "d2:ipi7e4:porti1024ee",
        "d2:ip7:1.1.1.1e",
        "d4:porti1024ee",
    ] {
        let data = format!("d8:intervali90e5:peersl{invalid}{GOOD}{invalid}{ALTERNATE}ee");
        let reply = parse(data.as_bytes(), 2, PeerFamilies::Ipv4).expect("two surviving peers");
        assert_eq!(
            reply.peers,
            [
                SocketAddr::from(([8, 8, 8, 8], 1024)),
                SocketAddr::from(([1, 1, 1, 1], 1025))
            ]
        );
    }
}

#[test]
fn compact_responses_keep_the_requested_prefix_and_require_complete_records() {
    for count in [MAX_TRACKER_PEERS, MAX_TRACKER_PEERS + 1] {
        let mut bytes = format!("d8:intervali60e5:peers{}:", count * 6).into_bytes();
        for port in 1024u16..1024 + count as u16 {
            bytes.extend([8, 8, 8, 8]);
            bytes.extend(port.to_be_bytes());
        }
        bytes.push(b'e');
        let result =
            parse(&bytes, MAX_TRACKER_PEERS as u16, PeerFamilies::Ipv4).expect("bounded prefix");
        assert_eq!(result.peers.len(), MAX_TRACKER_PEERS);
        assert_eq!(result.peers.last().expect("last valid").port(), 1151);
        assert_eq!(
            parse(&bytes, 1, PeerFamilies::Ipv4)
                .expect("small request")
                .peers
                .len(),
            1
        );
    }
    let tail = b"d8:intervali60e5:peers7:\x08\x08\x08\x08\x04\x00xe";
    assert_eq!(
        parse(tail, 1, PeerFamilies::Ipv4).err(),
        Some(TrackerError::Malformed)
    );
}

#[test]
fn surplus_dictionaries_are_consumed_even_after_the_candidate_budget_is_full() {
    let duplicates = GOOD.repeat(MAX_TRACKER_PEERS + 1);
    let data = format!("d8:intervali60e5:peersl{duplicates}{ALTERNATE}ee");
    assert_eq!(
        parse(data.as_bytes(), 2, PeerFamilies::Ipv4)
            .expect("unique")
            .peers
            .len(),
        2
    );
    for tail in ["d2:ip7:8.8.8.84:porti00ee", "d2:ip7:8.8.8.82:ip7:1.1.1.1e"] {
        let data = format!("d8:intervali60e5:peersl{duplicates}{tail}ee");
        assert_eq!(
            parse(data.as_bytes(), 1, PeerFamilies::Ipv4).err(),
            Some(TrackerError::Malformed)
        );
    }
    // Root + peers list cost seven tokens, each complete dictionary six.
    for extra in 0..=1 {
        let peers = GOOD.repeat(681 + extra);
        let data = format!("d8:intervali60e5:peersl{peers}ee");
        assert_eq!(
            parse(data.as_bytes(), 1, PeerFamilies::Ipv4).err(),
            (extra != 0).then_some(TrackerError::Limit)
        );
    }
}
