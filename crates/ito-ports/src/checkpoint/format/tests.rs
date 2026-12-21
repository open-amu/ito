//! Driver constants and values recovered from the store must agree on
//! validity without trimming, Unicode normalization or case folding.

use super::DriverFormat;

#[test]
fn limit_is_inclusive_and_both_representations_compare_by_exact_spelling() {
    const MAX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const FORMAT: DriverFormat = DriverFormat::from_static(MAX).expect("exactly 64 bytes");
    assert_eq!(MAX.len(), DriverFormat::MAX_BYTES);
    assert_eq!(FORMAT.as_str(), MAX);
    assert_eq!(DriverFormat::new(MAX).as_ref(), Some(&FORMAT));
    assert_ne!(
        DriverFormat::new(&MAX.to_ascii_uppercase()).as_ref(),
        Some(&FORMAT)
    );
    assert_eq!(DriverFormat::new("A"), DriverFormat::from_static("A"));
    for invalid in [
        "",
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdefx",
    ] {
        assert_eq!(DriverFormat::new(invalid), None);
        assert_eq!(DriverFormat::from_static(invalid), None);
    }
}

#[test]
fn storage_cannot_insert_whitespace_control_bytes_or_confusable_letters() {
    const ALLOWED: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789.-_+/";
    for byte in 0..=127u8 {
        let mut buf = [0; 1];
        let value = char::from(byte).encode_utf8(&mut buf);
        assert_eq!(
            DriverFormat::new(value).is_some(),
            ALLOWED.contains(&*value)
        );
    }
    for invalid in ["x\0y", "a b", " 1", "x\n", "lib／2", "é", "x/١"] {
        assert_eq!(DriverFormat::new(invalid), None);
        assert_eq!(DriverFormat::from_static(invalid), None);
    }
}
