//! Credential limits apply to raw input, retained values and sealed slots.

use super::{SourceKind::*, *};
use alloc::{format, vec};

const URL: &str = "https://tracker.invalid/a/secret?token=%2f";

#[test]
fn validate_each_role_before_a_secret_can_be_submitted() {
    let mut sources = SourceList::new();
    assert_eq!(
        sources.push(SourceKind::Tracker, 0, ""),
        Err(SourceError::Invalid)
    );
    for (kind, endpoint) in [
        (Tracker, URL),
        (Tracker, "udp://[2001:db8::1]:65535/announce"),
        (Tracker, "UDP://tracker.invalid:1"),
        (WebSeed, "https://192.0.2.1/dir/"),
        (HttpSeed, "http://host.invalid:80/?v=1"),
        (ExplicitPeer, "192.0.2.25:1"),
        (ExplicitPeer, "[2001:db8::1]:65535"),
    ] {
        SourceList::new()
            .push(kind, 0, endpoint)
            .expect("accepted syntax");
    }
    for value in [
        "",
        "file:///tmp/secret",
        "https://",
        "https:///path",
        "https://a:",
        "https://a:0",
        "https://a:65536",
        "http://a:+1",
        "https://a#f",
        "https://[::1]a",
        "https://[]",
        "http://a/%0",
        "https://a/%gg",
        "udp://host.invalid",
        "https://a:1:2",
        "https://a@b/",
        "http://a%2fb",
        "https://a/\r\n",
        "http://a\\b",
        "http://a b",
        "https://127.1",
        "http://3232235777",
        "https://0x7f000001",
        "https://a..b",
        "https://a.-b",
        "http://[fe80::1%25en0]",
    ] {
        assert_eq!(
            SourceList::new().push(Tracker, 0, value),
            Err(SourceError::Invalid)
        );
    }
    for kind in [WebSeed, HttpSeed, ExplicitPeer] {
        assert_eq!(
            SourceList::new().push(kind, 0, "udp://a:1"),
            Err(SourceError::Invalid)
        );
        assert_eq!(
            SourceList::new().push(kind, 1, URL),
            Err(SourceError::Invalid)
        );
    }
    for peer in [
        "host.invalid:1",
        "[::1%1]:9",
        "192.0.2.1:0",
        "192.0.2.1:65536",
    ] {
        assert_eq!(
            SourceList::new().push(ExplicitPeer, 0, peer),
            Err(SourceError::Invalid)
        );
    }
}

#[test]
fn input_limits_apply_even_to_duplicates_and_failed_insertions_preserve_order() {
    let mut list = SourceList::new();
    let tier = u16::try_from(MAX_SOURCES - 1).expect("tier");
    let full = format!("{URL}{}", "a".repeat(MAX_SOURCE_BYTES - URL.len()));
    assert_eq!(list.push(Tracker, tier + 1, URL), Err(SourceError::Limit));
    assert_eq!(
        list.push(Tracker, 0, &format!("{full}a")),
        Err(SourceError::Limit)
    );
    list.push(Tracker, tier, &full).expect("maximum");
    for _ in 1..MAX_SOURCES {
        list.push(Tracker, 0, &full).expect("duplicate");
    }
    assert_eq!(list.push(Tracker, 0, &full), Err(SourceError::Limit));
    assert_eq!(list.entries().len(), 1);
    assert_eq!(list.entries()[0].tier(), tier);
    assert!(!format!("{list:?}").contains("secret"));
}

#[test]
fn optional_inputs_count_rejections_but_only_retained_entries_are_authenticated() {
    fn authenticated(list: &SourceList) -> alloc::vec::Vec<u8> {
        let mut bytes = vec![];
        list.authenticate(|part| bytes.extend_from_slice(part));
        bytes
    }
    let mut strict = SourceList::new();
    let mut extracted = SourceList::new();
    for bad in ["", "wss://tracker.invalid/key", "udp://a.invalid"] {
        assert_eq!(strict.push(Tracker, 0, bad), Err(SourceError::Invalid));
        assert_eq!(
            extracted.consider(Tracker, 0, Some(bad.as_bytes())),
            Ok(false)
        );
    }
    assert_eq!(strict.discarded(), 0);
    assert_eq!(extracted.consider(Tracker, 0, None), Ok(false));
    assert_eq!(extracted.consider(Tracker, 0, Some(&[255])), Ok(false));
    assert_eq!(
        extracted.consider(WebSeed, 1, None),
        Err(SourceError::Invalid)
    );
    assert_eq!(
        extracted.consider(WebSeed, 0, Some(&vec![255; MAX_SOURCE_BYTES + 1])),
        Ok(false)
    );
    assert_eq!(
        extracted.consider(Tracker, 0, Some(URL.as_bytes())),
        Ok(true)
    );
    assert_eq!(
        extracted.consider(Tracker, 1, Some(URL.as_bytes())),
        Ok(false)
    );
    strict.push(Tracker, 0, URL).expect("manual");
    assert_eq!(extracted.discarded(), 6);
    assert_eq!(authenticated(&strict), authenticated(&extracted));
    for _ in 7..MAX_SOURCES {
        extracted
            .push(Tracker, 0, URL)
            .expect("shared input budget");
    }
    assert_eq!(extracted.consider(Tracker, 0, None), Ok(false));
    assert_eq!(extracted.push(WebSeed, 0, URL), Err(SourceError::Limit));
    assert_eq!(extracted.discarded(), 7);
    assert_eq!(authenticated(&strict), authenticated(&extracted));
}

#[test]
fn a_full_optional_batch_does_not_change_the_role_of_a_source() {
    let mut list = SourceList::new();
    for n in 0..MAX_SOURCES {
        list.push(Tracker, 0, &format!("{URL}/{n}"))
            .expect("full batch");
    }
    assert_eq!(
        list.consider(WebSeed, 1, Some(URL.as_bytes())),
        Err(SourceError::Invalid)
    );
    assert_eq!(list.consider(Tracker, 128, Some(URL.as_bytes())), Ok(false));
    assert_eq!(
        list.consider(Tracker, 128, Some(format!("{URL}/0").as_bytes())),
        Ok(false)
    );
    assert_eq!(list.discarded(), 1);
}

#[test]
fn keyed_input_distinguishes_roles_tiers_order_and_url_spelling() {
    let encoded = |pairs: &[(SourceKind, u16, &str)]| {
        let mut list = SourceList::new();
        for &(kind, tier, value) in pairs {
            list.push(kind, tier, value).expect("valid");
        }
        let mut bytes = Vec::new();
        list.authenticate(|part| bytes.extend_from_slice(part));
        bytes
    };
    let one = encoded(&[(Tracker, 0, URL)]);
    assert_eq!(one, encoded(&[(Tracker, 0, URL), (Tracker, 1, URL)]));
    assert_ne!(one, encoded(&[(Tracker, 1, URL)]));
    assert_ne!(one, encoded(&[(Tracker, 0, &URL.replace("%2f", "%2F"))]));
    assert_ne!(one, encoded(&[(WebSeed, 0, URL)]));
    assert_ne!(
        encoded(&[(WebSeed, 0, URL), (Tracker, 0, URL)]),
        encoded(&[(Tracker, 0, URL), (WebSeed, 0, URL)])
    );
}

#[test]
fn every_ciphertext_has_an_unambiguous_one_based_context() {
    let binding = SourceBinding {
        profile: ProfileId::new(1).expect("profile"),
        task: TaskId::new(2).expect("task"),
        source: SourceId::new(3).expect("source"),
    };
    for size in [0, MAX_CIPHERTEXT_BYTES + 1] {
        assert!(SealedEntry::new(Tracker, 0, vec![1; size]).is_none());
    }
    assert!(SealedEntry::new(HttpSeed, 1, vec![1]).is_none());
    assert!(SealedEntry::new(Tracker, MAX_SOURCES as u16, vec![1]).is_none());
    let many = |n| {
        (0..n)
            .map(|_| SealedEntry::new(Tracker, 3, vec![1; MAX_CIPHERTEXT_BYTES]).expect("maximum"))
            .collect()
    };
    for n in [0, MAX_SOURCES + 1] {
        assert!(SealedSources::new(binding, [2; 32], many(n)).is_none());
    }
    let set = SealedSources::new(binding, [2; 32], many(MAX_SOURCES)).expect("maximum");
    assert!(set.context(0).is_none());
    assert!(set.context(MAX_SOURCES as u16 + 1).is_none());
    for ordinal in 1..=MAX_SOURCES as u16 {
        assert_eq!(
            set.context(ordinal),
            Some(SourceContext {
                binding,
                ordinal,
                count: MAX_SOURCES as u16,
                kind: Tracker,
                tier: 3,
                tag: [2; 32]
            })
        );
    }
}

#[test]
fn cold_slots_reproduce_admission_bytes_without_retaining_decoded_values() {
    let binding = SourceBinding {
        profile: ProfileId::new(1).expect("profile"),
        task: TaskId::new(2).expect("task"),
        source: SourceId::new(3).expect("source"),
    };
    let mut list = SourceList::new();
    let mut recovered = Vec::new();
    for (ordinal, kind, tier, value) in [
        (1, Tracker, 2, URL),
        (2, WebSeed, 0, URL),
        (3, HttpSeed, 0, URL),
        (4, ExplicitPeer, 0, "127.0.0.1:9"),
    ] {
        list.push(kind, tier, value).expect("valid");
        let context = SourceContext {
            binding,
            count: 4,
            ordinal,
            kind,
            tier,
            tag: [9; 32],
        };
        context
            .authenticate_value(value, |part| recovered.extend_from_slice(part))
            .expect("slot");
        for invalid in [
            SourceContext {
                ordinal: 0,
                ..context
            },
            SourceContext {
                ordinal: 5,
                ..context
            },
            SourceContext {
                count: 129,
                ..context
            },
            SourceContext {
                kind: WebSeed,
                tier: 1,
                ..context
            },
        ] {
            assert!(
                invalid
                    .authenticate_value(value, |_| panic!("invalid bytes"))
                    .is_err()
            );
        }
        assert_eq!(
            context.authenticate_value("", |_| panic!("invalid bytes")),
            Err(SourceError::Invalid)
        );
    }
    let mut expected = Vec::new();
    list.authenticate(|part| expected.extend_from_slice(part));
    assert_eq!(recovered, expected);
}

#[test]
fn metainfo_rejects_empty_or_oversized_input_and_debug_hides_the_content() {
    let content = ContentId::V1([8; 20]);
    assert_eq!(MetainfoBytes::new([], content), Err(SourceError::Invalid));
    assert_eq!(
        MetainfoBytes::new(vec![0; MAX_METAINFO_BYTES + 1], content),
        Err(SourceError::Limit)
    );
    let envelope = MetainfoBytes::new(b"private", content).expect("bounded");
    assert_eq!(format!("{envelope:?}"), "MetainfoBytes { length: 7, .. }");
}

#[test]
fn untrusted_display_rows_cannot_escape_the_title_or_change_slot_order() {
    let entry = |id, path: &str| FileName {
        file_id: ito_domain::FileId::new(id).expect("nonzero"),
        path: path.into(),
        bytes: 3,
    };
    let names = |rows| TorrentNames::new("title".into(), true, rows);
    for bad in [
        "",
        ".ito",
        "..",
        "dir/../a",
        "con",
        "file ",
        "file.",
        "ab\u{202e}c",
        "ab\0c",
    ] {
        assert!(TaskTitle::new(bad).is_err(), "{bad:?}");
        assert!(names(vec![entry(1, bad)]).is_err(), "{bad:?}");
    }
    assert!(
        names(vec![])
            .expect("hidden-only layout")
            .files()
            .is_empty()
    );
    for rows in [
        vec![entry(2, "a"), entry(2, "b")],
        vec![entry(3, "b"), entry(2, "a")],
        vec![entry(2, "a"), entry(3, "a/b")],
        vec![entry(1, "a"), entry(3, "a")],
        vec![entry(u64::MAX, "a")],
    ] {
        assert!(names(rows).is_err());
    }
    let max = "題".repeat(85);
    let title = TaskTitle::new(&max).expect("255 bytes");
    assert_eq!(&*title, max);
    assert!(!format!("{title:?}").contains("題"));
    assert!(TaskTitle::new(&(max + "x")).is_err());
    assert!(names(vec![entry(1, "a"), entry(100_000, "b")]).is_ok());
    assert!(TorrentNames::new("a".into(), false, vec![entry(1, "b")]).is_err());
}
