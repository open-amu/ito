//! The fallback announce is used only without a viable tracker tier.
//! A bad endpoint must never change the identity or grant a route.

use super::*;
use ito_ports::sources::{MAX_SOURCE_BYTES, MAX_SOURCES};

#[test]
fn a_list_without_a_usable_tracker_yields_to_the_single_announce() {
    let raw = format!(
        "d8:announce{}13:announce-listll0:el{}ee4:infode8:url-list{}e",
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
            "d8:announce{}13:announce-list{empty}4:infodee",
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
            "d8:announce{}13:announce-listl{tiers}e4:infodee",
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
    let mut raw = b"d9:httpseedsl1:\xff0:e4:infode8:url-listl".to_vec();
    raw.extend(format!("{}{}ee", string("ftp://a.invalid"), string(SEED)).as_bytes());
    let (info, list) = Metainfo::extract(&raw).expect("binary source");
    assert_eq!(info.into_bytes(), b"d4:infodee");
    assert_eq!(list.discarded(), 3);
    assert_eq!(list.entries().len(), 1);
    assert_eq!(list.entries()[0].kind(), SourceKind::WebSeed);
    assert_eq!(list.entries()[0].value(), SEED);

    let input = |count: usize, bytes: usize| {
        format!(
            "d4:infode8:url-listl{}ee",
            string(&"x".repeat(bytes)).repeat(count)
        )
    };
    for (count, bytes) in [(MAX_SOURCES, 0), (1, MAX_SOURCE_BYTES)] {
        let (_, list) = Metainfo::extract(input(count, bytes).as_bytes()).expect("boundary");
        assert_eq!(list.discarded(), count);
    }
    for (count, bytes) in [(MAX_SOURCES + 1, 0), (1, MAX_SOURCE_BYTES + 1)] {
        assert_eq!(
            Metainfo::extract(input(count, bytes).as_bytes()).err(),
            Some(SourceError::Limit)
        );
    }
}

#[test]
fn binary_sections_and_the_private_flag_have_one_identity() {
    let mut clean = b"d4:infod4:name8:announce7:privatei1ee12:piece layersd32:".to_vec();
    clean.extend([255; 32]);
    clean.extend_from_slice(b"64:");
    clean.extend([0; 64]);
    clean.extend_from_slice(b"ee");
    let (info, _) = Metainfo::extract(&enrich(&clean)).expect("binary layers");
    assert!(info.is_private());
    assert_eq!(info.into_bytes(), clean);
    let input = format!(
        "d8:announce{}4:infod7:privatei0ee5:nodesle8:url-list{}e",
        string(TRACKER),
        string(SEED)
    );
    let (info, list) = Metainfo::extract(input.as_bytes()).expect("fallback");
    assert!(!info.is_private());
    assert_eq!(info.into_bytes(), b"d4:infod7:privatei0eee");
    assert_eq!(list.entries()[0].value(), TRACKER);
    assert_eq!(list.entries()[1].value(), SEED);
}

#[test]
fn malformed_tiers_duplicate_keys_and_ambiguous_private_flags_do_not_fall_back() {
    for raw in [
        "d4:infode4:infodee",
        "d4:infod7:privatei1e7:privatei0eee",
        "d4:infod7:private1:1ee",
        "d4:infod7:privatei2eee",
        "d4:infod8:announce1:aee",
        "d4:infodeetrailing",
        "d8:announcei3e4:infodee",
        "d13:announce-listl1:ae4:infodee",
        "d4:infode8:url-listli0eee",
        "d9:httpseedsli0ee4:infodee",
        "d4:infode12:piece layersd1:a1:bee",
    ] {
        assert_eq!(
            Metainfo::extract(raw.as_bytes()).err(),
            Some(SourceError::Invalid)
        );
    }
}

#[test]
fn tracker_tiers_are_limited_before_duplicate_elimination() {
    let group = format!("l{}e", string(TRACKER));
    let input = |n| format!("d13:announce-listl{}e4:infodee", group.repeat(n));
    let (_, list) = Metainfo::extract(input(MAX_SOURCES).as_bytes()).expect("maximum");
    assert_eq!(list.entries().len(), 1);
    assert_eq!(
        Metainfo::extract(input(MAX_SOURCES + 1).as_bytes()).err(),
        Some(SourceError::Limit)
    );
}
