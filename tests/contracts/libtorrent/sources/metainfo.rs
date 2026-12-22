//! A fallback announce is used only without a tier list. Malformed input
//! is never repaired into a different torrent or an unauthenticated route.

use super::*;
use ito_ports::sources::MAX_SOURCES;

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
        "d13:announce-listle4:infodee",
        "d13:announce-listllee4:infodee",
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
