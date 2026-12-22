//! No truncation, invalid last row or duplicate should publish a prefix.

use super::*;

fn row(ip: u32, port: u32) -> Endpoint {
    let peer = SocketAddr::new(
        core::net::Ipv4Addr::from_bits(ip).into(),
        u16::try_from(port).expect("port"),
    );
    Endpoint::new(peer).expect("endpoint")
}

fn page(count: u32) -> Page {
    Page {
        count,
        peers: core::array::from_fn(|i| row(0x0b000001, 1024 + u32::try_from(i).expect("row"))),
    }
}

#[test]
fn exact_empty_and_full_pages_pass_but_a_bad_tail_rejects_the_page() {
    assert!(page(0).decode().expect("empty").is_empty());
    assert_eq!(page(128).decode().expect("full").len(), LIMIT);
    assert_eq!(page(129).decode(), Err(NativeError::Protocol));
    for invalid in [
        [0x0b000001, 1024],
        [0x0b000001, 1023],
        [0x7f000001, 6881],
        [0x0a000001, 6881],
    ] {
        let mut raw = page(128);
        raw.peers[LIMIT - 1] = row(invalid[0], invalid[1]);
        assert_eq!(raw.decode(), Err(NativeError::Protocol));
    }
}

#[test]
fn mixed_pages_preserve_the_family_and_reject_translated_peers() {
    let mut mixed = page(2);
    let peer = "[2001:4860::123]:65535".parse().expect("IPv6");
    mixed.peers[1] = Endpoint::new(peer).expect("encode");
    assert_eq!(mixed.decode().expect("mixed")[1], peer);
    for peer in [
        "[::ffff:8.8.8.8]:6881",
        "[2002:808:808::]:6881",
        "[64:ff9b::808:808]:6881",
    ] {
        let mut invalid = page(2);
        invalid.peers[1] = Endpoint::new(peer.parse().expect("IPv6")).expect("encode");
        assert_eq!(invalid.decode(), Err(NativeError::Protocol));
    }
}
