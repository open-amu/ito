//! Validate hostile outer fields before exposing any borrowed node.

use super::{Bencode, BencodeError};

#[test]
fn byte_ranges_and_nested_binary_keys_are_preserved_without_copying() {
    let input = b"d0:i-42e1:ald1:\x001:\xff1:\xff0:ee1:b3:deee";
    let root = Bencode::parse(input).expect("canonical dictionary");
    assert!(root.bytes().is_none() && root.list().is_none() && root.integer().is_none());
    let mut entries = root.dictionary().expect("pairs");
    let (first, number) = entries.next().expect("empty key");
    assert!(first.is_empty());
    assert_eq!(number.integer(), Some(-42));
    assert!(number.dictionary().is_none() && number.bytes().is_none());
    let (key, items) = entries.next().expect("list");
    assert_eq!(key, b"a");
    let mut values = items.list().expect("items");
    let child = values.next().expect("nested dictionary");
    assert_eq!(child.encoded(), b"d1:\x001:\xff1:\xff0:e");
    assert_eq!(child.encoded().as_ptr(), input[12..].as_ptr());
    assert!(values.next().is_none());
    let mut binary = child.dictionary().expect("dictionary");
    let (key, value) = binary.next().expect("binary key");
    assert_eq!(key, &[0]);
    assert_eq!(value.bytes(), Some(&[255][..]));
    assert_eq!(binary.next().expect("empty value").1.bytes(), Some(&[][..]));
    assert!(binary.next().is_none());
    assert_eq!(
        entries.next().expect("delimiters").1.bytes(),
        Some(&b"dee"[..])
    );
    assert!(entries.next().is_none());
}

#[test]
fn duplicate_or_incomplete_pairs_are_rejected_even_inside_unread_fields() {
    for malformed in [
        "",
        "e",
        "de0:",
        "lee",
        "d",
        "l",
        "d0:e",
        "di1e0:e",
        "dle0:e",
        "d1:b0:1:a0:1:b0:e",
        "d2:ab0:1:a0:2:ab0:e",
        "d1:a0:1:a0:e",
        "d1:a0:01:a0:e",
        "d07:privatei1e1:z0:7:privatei0ee",
        "d0:le0:lee",
        "d1:ad1:b0:1:b0:ee",
        "ld1:ale1:ae",
        "d1:ai0e1:bldeeee",
    ] {
        assert_eq!(
            Bencode::parse(malformed.as_bytes()).expect_err("invalid pair"),
            BencodeError::Invalid
        );
    }
    for valid in [
        "le",
        "de",
        "d1:b0:1:a0:e",
        "d2:ab0:1:a0:e",
        "d0:le1:adee",
        "d1:a0:2:ab0:e",
        "ld1:ai0e1:b0:ee",
    ] {
        assert!(Bencode::parse(valid.as_bytes()).is_ok());
    }
}

#[test]
fn invalid_decimal_fields_cannot_become_lengths_or_disable_privacy() {
    for malformed in [
        "i+1e",
        "ie",
        "i-e",
        "i 1e",
        "i0",
        "i1.0e",
        "i9223372036854775808e",
        "i-9223372036854775808e",
        "18446744073709551616:",
        "99999999999999999999999:",
        "02:a",
        "-1:a",
        ":foo",
        "0",
        "3:aa",
    ] {
        assert_eq!(
            Bencode::parse(malformed.as_bytes()).expect_err("invalid decimal"),
            BencodeError::Invalid
        );
    }
    for (raw, value) in [("02:ab", "ab"), ("00:", "")] {
        let parsed = Bencode::parse(raw.as_bytes()).expect("decimal byte count");
        assert_eq!(parsed.encoded(), raw.as_bytes());
        assert_eq!(parsed.bytes(), Some(value.as_bytes()));
    }
    for (raw, value) in [("i00e", 0), ("i-0e", 0), ("i-01e", -1)] {
        let parsed = Bencode::parse(raw.as_bytes()).expect("leading zero");
        assert_eq!(parsed.encoded(), raw.as_bytes());
        assert_eq!(parsed.integer(), Some(value));
    }
    for number in [0, -1, 1, i64::MAX, -i64::MAX] {
        let text = format!("i{number}e");
        let parsed = Bencode::parse(text.as_bytes()).expect("representable");
        assert_eq!(parsed.integer(), Some(number));
    }
}

#[test]
fn every_truncation_fails_and_diagnostics_never_echo_source_bytes() {
    let encoded = b"d8:announce9:sensitive4:infod7:privatei1eee";
    for size in 0..encoded.len() {
        let error = Bencode::parse(&encoded[..size]).expect_err("truncated");
        assert!(!format!("{error:?} {error}").contains("sensitive"));
    }
    let complete = Bencode::parse(encoded).expect("valid");
    assert!(!format!("{complete:?}").contains("sensitive"));
    assert_eq!(complete.encoded(), encoded);
}

#[test]
fn the_last_legal_depth_and_token_fit_but_one_more_exceeds_the_budget() {
    for nesting in [99, 100] {
        let containers = "l".repeat(nesting) + &"e".repeat(nesting);
        let parsed = Bencode::parse(containers.as_bytes());
        if nesting == 99 {
            assert_eq!(parsed.expect("depth").encoded(), containers.as_bytes());
        } else {
            assert_eq!(parsed.expect_err("too deep"), BencodeError::Limit);
        }
    }
    let mut input = "l".to_owned() + &"le".repeat(4_999_999) + "e";
    assert!(Bencode::parse(input.as_bytes()).is_ok());
    input.insert_str(input.len() - 1, "0:");
    assert_eq!(
        Bencode::parse(input.as_bytes()).expect_err("token count"),
        BencodeError::Limit
    );
}

#[test]
fn the_wire_size_limit_counts_the_string_header_too() {
    let mut bytes = b"104857590:".to_vec();
    bytes.resize(100 << 20, b'e');
    assert!(Bencode::parse(&bytes).is_ok());
    bytes[8] = b'1';
    bytes.push(b'e');
    assert_eq!(
        Bencode::parse(&bytes).expect_err("bytes"),
        BencodeError::Limit
    );
}
