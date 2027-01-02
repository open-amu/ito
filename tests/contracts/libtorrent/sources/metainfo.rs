//! The fallback announce is used only without a viable tracker tier.
//! A bad endpoint must never change the identity or grant a route.

use super::*;
use ito_ports::sources::{ContentId, MAX_SOURCE_BYTES, MAX_SOURCES};

const INFO: &str = "d6:lengthi3e4:name1:x12:piece lengthi16384e6:pieces20:12345678901234567890e";

#[path = "metainfo/names.rs"]
mod names;

#[test]
fn a_list_without_a_usable_tracker_yields_to_the_single_announce() {
    let raw = format!(
        "d8:announce{}13:announce-listll0:el{}ee4:info{INFO}8:url-list{}e",
        string(SECOND),
        string("wss://a.invalid"),
        string("ftp://a.invalid")
    );
    let (_, list) = Metainfo::extract(raw.as_bytes()).expect("fallback");
    assert_eq!(list.entries().len(), 1);
    assert_eq!(list.entries()[0].value(), SECOND);
    assert_eq!(list.discarded(), 3);
    for empty in ["le", "llee"] {
        let raw = format!(
            "d8:announce{}13:announce-list{empty}4:info{INFO}e",
            string(SECOND)
        );
        let (_, list) = Metainfo::extract(raw.as_bytes()).expect("empty tiers");
        assert_eq!(list.entries().len(), 1);
        assert_eq!(list.entries()[0].value(), SECOND);
        assert_eq!(list.discarded(), 0);
    }
}

#[test]
fn an_eligible_tier_suppresses_the_fallback_and_dropped_tiers_leave_no_gaps() {
    let first = string(TRACKER);
    let second = string(SECOND);
    let third = string("https://third.invalid");
    let rejected = string("wss://a.invalid");
    let input = |tiers: &str| {
        format!(
            "d8:announce{}13:announce-listl{tiers}e4:info{INFO}e",
            string("https://fallback.invalid")
        )
    };
    let raw = input(&format!(
        "lel{rejected}el{first}0:{second}el{second}el{third}e"
    ));
    let pristine = input(&format!("l{first}{second}el{third}e"));
    let (_, list) = Metainfo::extract(raw.as_bytes()).expect("filtered");
    let (_, control) = Metainfo::extract(pristine.as_bytes()).expect("pristine");
    assert_eq!(list.discarded(), 2);
    assert_eq!(
        list.entries()
            .iter()
            .map(|e| (e.tier(), e.value()))
            .collect::<Vec<_>>(),
        [(0, TRACKER), (0, SECOND), (1, "https://third.invalid")]
    );
    assert_eq!(authenticated(&list), authenticated(&control));
}

#[test]
fn invalid_seed_bytes_are_counted_before_deduplication_and_never_become_endpoints() {
    let mut raw = b"d9:httpseedsl1:\xff0:e".to_vec();
    raw.extend_from_slice(format!("4:info{INFO}8:url-listl").as_bytes());
    raw.extend(format!("{}{}ee", string("ftp://a.invalid"), string(SEED)).as_bytes());
    let (info, list) = Metainfo::extract(&raw).expect("binary source");
    assert_eq!(info.into_bytes(), format!("d4:info{INFO}e").as_bytes());
    assert_eq!(list.discarded(), 3);
    assert_eq!(list.entries().len(), 1);
    assert_eq!(list.entries()[0].kind(), SourceKind::WebSeed);
    assert_eq!(list.entries()[0].value(), SEED);

    let input = |count: usize, bytes: usize| {
        format!(
            "d4:info{INFO}8:url-listl{}ee",
            string(&"x".repeat(bytes)).repeat(count)
        )
    };
    for (count, bytes) in [(MAX_SOURCES, 0), (1, MAX_SOURCE_BYTES)] {
        let (_, list) = Metainfo::extract(input(count, bytes).as_bytes()).expect("boundary");
        assert_eq!(list.discarded(), count);
    }
    for (count, bytes) in [(MAX_SOURCES + 1, 0), (1, MAX_SOURCE_BYTES + 1)] {
        let (_, list) = Metainfo::extract(input(count, bytes).as_bytes()).expect("drop excess");
        assert_eq!(list.discarded(), count);
        assert!(list.entries().is_empty());
    }
}

#[test]
fn binary_sections_and_the_private_flag_have_one_identity() {
    let mut clean = b"d4:infod6:lengthi3e4:name8:announce12:piece lengthi16384e6:pieces20:123456789012345678907:privatei1ee12:piece layersd32:".to_vec();
    clean.extend([255; 32]);
    clean.extend_from_slice(b"64:");
    clean.extend([0; 64]);
    clean.extend_from_slice(b"ee");
    let (info, _) = Metainfo::extract(&enrich(&clean)).expect("binary layers");
    assert!(info.is_private());
    assert_eq!(info.into_bytes(), clean);
    let input = format!(
        "d8:announce{}4:infod6:lengthi3e4:name1:x12:piece lengthi16384e6:pieces20:123456789012345678907:privatei0ee5:nodesle8:url-list{}e",
        string(TRACKER),
        string(SEED)
    );
    let (info, list) = Metainfo::extract(input.as_bytes()).expect("fallback");
    assert!(!info.is_private());
    assert_eq!(info.into_bytes(), b"d4:infod6:lengthi3e4:name1:x12:piece lengthi16384e6:pieces20:123456789012345678907:privatei0eee");
    assert_eq!(list.entries()[0].value(), TRACKER);
    assert_eq!(list.entries()[1].value(), SEED);
}

#[test]
fn duplicates_remain_ambiguous_but_noncanonical_privacy_never_means_public() {
    let fields = INFO.strip_suffix('e').expect("open dictionary");
    for raw in [
        format!("d4:info{INFO}4:info{INFO}e"),
        format!("d4:info{fields}7:privatei1e7:privatei0eee"),
        format!("d4:info{fields}7:privatei1e1:zi0e7:privatei0eee"),
        format!("d4:info{INFO}etrailing"),
        format!("d4:info{INFO}1:zd1:bi0e1:ai1e1:bi0eee"),
        format!("d4:info{INFO}12:piece layersd1:a1:bee"),
    ] {
        assert_eq!(
            Metainfo::extract(raw.as_bytes()).err(),
            Some(SourceError::Invalid)
        );
    }
    for flag in ["1:1", "i2e", "i-0e", "i00e", "de"] {
        let input = format!("d4:info{fields}7:private{flag}ee");
        let (info, _) = Metainfo::extract(input.as_bytes()).expect("noncanonical privacy");
        assert!(info.is_private());
        assert_eq!(info.into_bytes(), input.as_bytes());
    }
    for (raw, discarded) in [
        (format!("d4:infod8:announce1:a{}e", &INFO[1..]), 0),
        (format!("d8:announcei3e4:info{INFO}e"), 1),
        (format!("d13:announce-listl1:ae4:info{INFO}e"), 0),
        (format!("d4:info{INFO}8:url-listli0eee"), 1),
        (format!("d9:httpseedsli0ee4:info{INFO}e"), 1),
    ] {
        let (_, list) = Metainfo::extract(raw.as_bytes()).expect("ignored routing field");
        assert_eq!(list.discarded(), discarded);
        assert!(list.entries().is_empty());
    }
}

#[test]
fn duplicate_tiers_do_not_fill_the_retained_endpoint_budget() {
    let group = format!("l{}e", string(TRACKER));
    let input = |n| format!("d13:announce-listl{}e4:info{INFO}e", group.repeat(n));
    let (_, list) = Metainfo::extract(input(MAX_SOURCES).as_bytes()).expect("maximum");
    assert_eq!(list.entries().len(), 1);
    let (_, more) = Metainfo::extract(input(MAX_SOURCES + 1).as_bytes()).expect("duplicates");
    assert_eq!(more.discarded(), 0);
    assert_eq!(authenticated(&list), authenticated(&more));
}

#[test]
fn routing_free_dictionary_without_a_layout_cannot_become_durable_metainfo() {
    assert_eq!(
        Metainfo::extract(b"d4:infodee").err(),
        Some(SourceError::Invalid)
    );
}

#[test]
fn original_info_alone_defines_each_hash_even_when_piece_layers_are_absent() {
    // Independently hashed the exact info dictionaries of these three fixtures.
    let v1 = ContentId::V1([
        240, 61, 44, 206, 30, 137, 159, 230, 171, 105, 236, 133, 155, 19, 223, 189, 121, 203, 255,
        173,
    ]);
    let v2 = ContentId::V2([
        54, 70, 189, 2, 174, 150, 169, 25, 241, 166, 131, 7, 92, 134, 111, 0, 249, 227, 218, 210,
        123, 59, 156, 124, 14, 48, 98, 242, 252, 230, 241, 69,
    ]);
    let hybrid = ContentId::Hybrid {
        v1: [
            79, 249, 14, 92, 245, 68, 203, 213, 179, 144, 100, 0, 189, 155, 70, 149, 158, 157, 255,
            197,
        ],
        v2: [
            249, 131, 194, 118, 245, 155, 207, 95, 227, 118, 184, 10, 52, 194, 48, 72, 137, 167,
            104, 104, 1, 177, 180, 211, 4, 69, 253, 36, 28, 33, 187, 249,
        ],
    };
    for (bytes, expected) in [
        (format!("d4:info{INFO}e").into_bytes(), v1),
        (formats::metadata(formats::Format::V2), v2),
        (formats::metadata(formats::Format::Hybrid), hybrid),
    ] {
        let (original, _) = Metainfo::extract(&enrich(&bytes)).expect("extracted");
        assert_eq!(original.metainfo_bytes().content_id(), expected);
        assert_eq!(original.metainfo_bytes().bytes(), bytes);
        let mut other = bytes
            .strip_suffix(b"12:piece layersdee")
            .map_or_else(|| bytes[..bytes.len() - 1].to_vec(), |body| body.to_vec());
        if expected == v1 {
            other.extend_from_slice(b"12:piece layersde");
        }
        other.push(b'e');
        assert_ne!(other, bytes);
        let (equivalent, _) = Metainfo::extract(&other).expect("same info");
        assert_eq!(equivalent.metainfo_bytes().content_id(), expected);
        assert_eq!(equivalent.metainfo_bytes().bytes(), other);
    }
}
