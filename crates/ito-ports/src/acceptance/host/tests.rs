//! UUID punctuation and leading zeros are part of the text representation.

use super::HostTaskId;

#[test]
fn parsing_never_drops_bytes_or_accepts_an_integer_sign() {
    let canonical = "00010203-0405-0607-0809-0a0b0c0d0e0f";
    let key: HostTaskId = canonical.parse().expect("uuid");
    assert_eq!(key.to_bytes(), core::array::from_fn(|i| i as u8));
    for bad in [
        "+0010203-0405-0607-0809-0a0b0c0d0e0f",
        "00010203:0405-0607-0809-0a0b0c0d0e0f",
        "é010203-0405-0607-0809-0a0b0c0d0e0f",
        "00010203-0405-0607-0809-0a0b0c0d0e0",
        "00010203-0405-0607-0809-0a0b0c0d0e0f0",
    ] {
        assert!(bad.parse::<HostTaskId>().is_err());
    }
}
