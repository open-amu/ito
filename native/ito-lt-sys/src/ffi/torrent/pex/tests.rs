//! No truncation, invalid last row or duplicate should publish a prefix.

use super::*;

fn page(count: u32) -> Page {
    Page {
        count,
        peers: core::array::from_fn(|i| [0x0b000001, 1024 + u32::try_from(i).expect("row")]),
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
        [0x0b000001, 65536],
        [0x7f000001, 6881],
        [0x0a000001, 6881],
    ] {
        let mut raw = page(128);
        raw.peers[LIMIT - 1] = invalid;
        assert_eq!(raw.decode(), Err(NativeError::Protocol));
    }
}
