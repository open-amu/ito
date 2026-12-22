//! A response may contain either family first. Both use one candidate
//! budget, with structural validation even when a family is disabled.

use super::*;
use std::net::Ipv6Addr;

const GLOBAL: &str = "2606:4700:4700::1111";

fn compact(ip: &str, port: u16) -> Vec<u8> {
    let mut record = ip.parse::<Ipv6Addr>().expect("IPv6").octets().to_vec();
    record.extend(port.to_be_bytes());
    record
}

fn reply(v4: &[u8], v6: &[u8], ipv6_first: bool) -> Vec<u8> {
    let mut data = b"d8:intervali90e".to_vec();
    let mut fields = [("5:peers", v4), ("6:peers6", v6)];
    if ipv6_first {
        fields.reverse();
    }
    for (field, bytes) in fields {
        if !bytes.is_empty() {
            data.extend(format!("{field}{}:", bytes.len()).bytes());
            data.extend(bytes);
        }
    }
    data.push(b'e');
    data
}

#[test]
fn complete_ipv6_only_announces_have_a_valid_interval_even_without_ipv4() {
    let data = reply(&[], &compact(GLOBAL, 6881), false);
    let result = parse(&data, 1, PeerFamilies::Dual).expect("IPv6-only announce");
    assert_eq!(result.interval, 90);
    assert_eq!(
        result.peers,
        [format!("[{GLOBAL}]:6881")
            .parse::<SocketAddr>()
            .expect("peer")]
    );
    let disabled = parse(&data, 1, PeerFamilies::Ipv4).expect("accepted without candidates");
    assert_eq!(disabled.interval, 90);
    assert!(disabled.peers.is_empty());
}

#[test]
fn invalid_ipv6_framing_never_escapes_as_partial_ipv4_success() {
    for tail in ["6:peers61:x", "6:peers6le", "6:peers60:6:peers60:"] {
        let data = format!("d8:intervali60e5:peersl{GOOD}e{tail}e");
        for allowed in [PeerFamilies::Dual, PeerFamilies::Ipv4, PeerFamilies::Ipv6] {
            assert_eq!(
                parse(data.as_bytes(), 1, allowed).err(),
                Some(TrackerError::Malformed)
            );
        }
    }
    for bytes in [17, 19, 35, 37] {
        let data = reply(&[8, 8, 8, 8, 4, 0], &vec![0; bytes], false);
        assert_eq!(
            parse(&data, 1, PeerFamilies::Dual).err(),
            Some(TrackerError::Malformed)
        );
    }
}

#[test]
fn compact_and_dictionary_candidates_share_identity_and_skip_ambiguous_endpoints() {
    let mut dictionaries = String::new();
    let mut binary = Vec::new();
    for (ip, port) in [
        ("::1", 6881),
        ("::ffff:8.8.8.8", 6881),
        ("2002:808:808::1", 6881),
        ("64:ff9b::808:808", 6881),
        ("2001:db8::1", 6881),
        (GLOBAL, 1023),
        (GLOBAL, 1024),
        (GLOBAL, 65535),
    ] {
        dictionaries.push_str(&format!("d2:ip{}:{ip}4:porti{port}ee", ip.len()));
        binary.extend(compact(ip, port));
    }
    for with_compact in [false, true] {
        let mut data = format!("d8:intervali90e5:peersl{dictionaries}{GOOD}e").into_bytes();
        if with_compact {
            data.extend(format!("6:peers6{}:", binary.len()).bytes());
            data.extend(&binary);
        }
        data.push(b'e');
        let peers = parse(&data, 8, PeerFamilies::Dual).expect("dual").peers;
        assert_eq!(peers.len(), 3);
        assert!(peers[0].is_ipv6());
        assert_eq!(peers[0].port(), 1024);
        assert_eq!(peers[1].port(), 65535);
        assert!(peers[2].is_ipv4());
        assert_eq!(
            parse(&data, 1, PeerFamilies::Ipv4).expect("IPv4").peers,
            [peers[2]]
        );
    }
    let peers = parse(&reply(&[], &binary, true), 8, PeerFamilies::Dual)
        .expect("v6")
        .peers;
    assert_eq!(peers.len(), 2);
}

#[test]
fn either_family_can_fill_spare_capacity_without_displacing_the_other() {
    for count in [MAX_TRACKER_PEERS, MAX_TRACKER_PEERS + 1] {
        let mut v4 = Vec::new();
        let mut v6 = Vec::new();
        for port in 1024u16..1024 + count as u16 {
            v4.extend([8, 8, 8, 8]);
            v4.extend(port.to_be_bytes());
            v6.extend(compact(GLOBAL, port));
        }
        let want = MAX_TRACKER_PEERS as u16;
        assert_eq!(
            parse(&reply(&[], &v6, false), want, PeerFamilies::Dual)
                .expect("only v6")
                .peers
                .len(),
            MAX_TRACKER_PEERS
        );
        for first in [false, true] {
            let data = reply(&v4, &v6, first);
            let dual = parse(&data, want, PeerFamilies::Dual).expect("dual").peers;
            assert_eq!(dual.len(), MAX_TRACKER_PEERS);
            for (i, p) in dual.iter().enumerate() {
                assert_eq!(p.is_ipv6(), (i < 64) == first);
                assert_eq!(p.port(), 1024 + (i % 64) as u16);
            }
            let single = parse(&data, want, PeerFamilies::Ipv4)
                .expect("IPv4 only")
                .peers;
            assert_eq!(single.len(), MAX_TRACKER_PEERS);
            assert!(single.iter().all(SocketAddr::is_ipv4));
            let only6 = parse(&data, want, PeerFamilies::Ipv6)
                .expect("IPv6 only")
                .peers;
            assert_eq!(only6.len(), usize::from(want));
            assert!(only6.iter().all(SocketAddr::is_ipv6));
            let odd = parse(&data, 3, PeerFamilies::Dual).expect("odd").peers;
            assert_eq!(odd.len(), 3);
            assert_eq!(odd[0].is_ipv6(), first);
            assert_eq!(odd[1].is_ipv6(), first);
            assert_ne!(odd[2].is_ipv6(), first);
            let surplus = parse(&reply(&v4, &v6[..18], first), want, PeerFamilies::Dual)
                .expect("spare")
                .peers;
            assert_eq!(surplus.len(), MAX_TRACKER_PEERS);
            assert_eq!(surplus.iter().filter(|p| p.is_ipv6()).count(), 1);
        }
    }
}
