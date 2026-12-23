//! Percent decoding belongs to the source field, never to the query as a whole.

use super::*;
use ito_libtorrent::sources::{MAX_MAGNET_BYTES, MAX_MAGNET_FIELDS};
use ito_ports::sources::{MAX_SOURCE_BYTES, MAX_SOURCES};

const ONE: &str = "magnet:?xt=urn:btih:0123456789012345678901234567890123456789";

#[test]
fn empty_query_fields_keep_source_order_and_still_consume_the_field_budget() {
    let raw = format!("magnet:?&&tr={SECOND}&&&{}&&ws={SEED}&&", &ONE[8..]);
    let (magnet, list) = Magnet::extract(&raw).expect("empty fields");
    let (_, canonical) = Magnet::extract(&format!("{ONE}&tr={SECOND}&ws={SEED}")).expect("control");
    assert_eq!(magnet.into_topics(), ONE);
    assert_eq!(list.discarded(), 0);
    assert_eq!(authenticated(&list), authenticated(&canonical));

    let full = format!(
        "magnet:?{}{}&",
        "&".repeat(MAX_MAGNET_FIELDS - 1),
        &ONE[8..]
    );
    assert_eq!(
        Magnet::extract(&full).expect("field limit").0.into_topics(),
        ONE
    );
    assert_eq!(
        Magnet::extract(&format!("{full}&")).err(),
        Some(SourceError::Limit)
    );
}

#[test]
fn topic_case_normalization_preserves_the_digest_and_does_not_fold_credentials() {
    let btih = "AbCD".repeat(10);
    let btmh = "fA".repeat(32);
    let tracker = "https://a.invalid/UpperCase?Key=MiXeD%2F";
    let uri = format!(
        "magnet:?xt=URN:BtIH:{btih}&tr={}&&XT.2=UrN%3AbTmH%3A1220{btmh}",
        tracker.replace('%', "%25")
    );
    let (magnet, sources) = Magnet::extract(&uri).expect("mixed case hybrid");
    assert_eq!(
        magnet.into_topics(),
        format!(
            "magnet:?xt=urn:btih:{}&xt=urn:btmh:1220{}",
            "abcd".repeat(10),
            "fa".repeat(32)
        )
    );
    assert_eq!(sources.entries()[0].value(), tracker);
    let base32 = "magnet:?xt=URN%3ABTIH%3AAERUKZ4JAERUKZ4JAERUKZ4JAERUKZ4J";
    assert_eq!(
        Magnet::extract(base32).expect("base32").0.into_topics(),
        ONE
    );
}

#[test]
fn base32_topics_become_exact_hex_without_forwarding_any_discovery_inputs() {
    for topic in [
        "AERUKZ4JAERUKZ4JAERUKZ4JAERUKZ4J",
        "aerukz4jaerukz4jaerukz4jaerukz4j",
    ] {
        let uri = format!("magnet:?xt=urn:btih:{topic}&tr={SECOND}");
        let (magnet, sources) = Magnet::extract(&uri).expect("base32 btih");
        assert_eq!(magnet.into_topics(), ONE);
        assert_eq!(sources.entries()[0].value(), SECOND);
    }
    let v2 = format!("xt=urn:btmh:1220{}", "ab".repeat(32));
    let uri = format!("magnet:?{v2}&XT.1=urn%3Abtih%3A{}", "7".repeat(32));
    let (hybrid, sources) = Magnet::extract(&uri).expect("all bits set");
    assert!(sources.entries().is_empty());
    assert_eq!(
        hybrid.into_topics(),
        format!("magnet:?{v2}&xt=urn:btih:{}", "f".repeat(40))
    );
}

#[test]
fn unsupported_discovery_options_leave_the_supported_trackers_in_order() {
    let uri = format!("{ONE}&tr=wss://a.invalid&ws=&tr={SECOND}&x.pe=peer.invalid:9&");
    let (magnet, list) = Magnet::extract(&uri).expect("compatible subset");
    assert_eq!(magnet.into_topics(), ONE);
    assert_eq!(list.entries().len(), 1);
    assert_eq!(list.entries()[0].tier(), 0);
    assert_eq!(list.entries()[0].value(), SECOND);
    assert_eq!(list.discarded(), 3);
}

#[test]
fn irrelevant_parameters_and_discarded_trackers_do_not_renumber_authenticated_sources() {
    let good = format!("{ONE}&tr={SECOND}&ws={SEED}&tr={TRACKER}");
    let mixed = format!("{ONE}&tr=&tr={SECOND}&tr={SECOND}&dn=test&tr=%&ws={SEED}&tr={TRACKER}&");
    let (_, list) = Magnet::extract(&mixed).expect("subset");
    let (_, control) = Magnet::extract(&good).expect("control");
    assert_eq!(list.entries()[2].tier(), 1);
    assert_eq!(list.discarded(), 2);
    assert_eq!(authenticated(&list), authenticated(&control));
}

#[test]
fn only_exact_topics_and_never_peers_trackers_or_display_names_reach_registration() {
    let v2 = format!("xt=urn:btmh:1220{}", "ab".repeat(32));
    let raw = format!(
        "{ONE}&tr=https%3A%2F%2Fa.invalid%2Fp%252Fv%3Fx%3D1%26k%3D%2B+&dn=secret&x.pe=%5B2001%3Adb8%3A%3A1%5D%3A7&ws={SEED}&tr={SECOND}&{v2}"
    );
    let (magnet, list) = Magnet::extract(&raw).expect("hybrid");
    assert_eq!(magnet.into_topics(), format!("{ONE}&{v2}"));
    assert_eq!(
        list.entries()
            .iter()
            .map(|e| (e.kind(), e.tier(), e.value()))
            .collect::<Vec<_>>(),
        [
            (SourceKind::Tracker, 0, "https://a.invalid/p%2Fv?x=1&k=++"),
            (SourceKind::ExplicitPeer, 0, "[2001:db8::1]:7"),
            (SourceKind::WebSeed, 0, SEED),
            (SourceKind::Tracker, 1, SECOND),
        ]
    );
    let encoded = ONE.replace(':', "%3A").replacen("magnet%3A", "magnet:", 1);
    assert_eq!(
        Magnet::extract(&encoded)
            .expect("encoded topic")
            .0
            .into_topics(),
        ONE
    );
    let t = Trial::new(pieces::metadata(), 64);
    let task = t.snapshot();
    assert!(matches!(
        Libtorrent::<WriteHandle>::from_magnet(
            task.execution().session,
            t.host.history,
            task.download(),
            ManifestId::new(1).expect("manifest"),
            raw,
            ito_libtorrent::LoopbackPeer::new(42).expect("test peer"),
            64
        ),
        Err(DriverError::Invalid)
    ));
    t.driver.close().expect("close");
}

#[test]
fn numbered_and_mixed_case_parameters_retain_every_topic_and_source() {
    let v2 = format!("urn:btmh:1220{}", "ab".repeat(32));
    let uri = format!("{ONE}&TR.1={TRACKER}&tr.2={SECOND}&WS.3={SEED}&X.PE=192.0.2.2:1&XT.2={v2}");
    let (magnet, list) = Magnet::extract(&uri).expect("numbered sources");
    assert_eq!(list.entries().len(), 4);
    assert_eq!(
        list.entries()[0].value(),
        "https://a.invalid/opaque-key/announce?sig=p/v"
    );
    assert_eq!(list.entries()[1].tier(), 1);
    assert_eq!(list.entries()[2].kind(), SourceKind::WebSeed);
    assert_eq!(list.entries()[3].kind(), SourceKind::ExplicitPeer);
    assert_eq!(magnet.into_topics(), format!("{ONE}&xt={v2}"));
    let duplicate = ONE.replace("xt=", "XT.1=");
    assert!(Magnet::extract(&format!("{duplicate}&xt.2={}", &ONE[11..])).is_err());
}

#[test]
fn unusable_optional_endpoints_are_counted_without_creating_a_route() {
    for suffix in [
        "&tr=",
        "&tr=%",
        "&ws=%2",
        "&ws=%xz",
        "&tr=%ff",
        "&x.pe=example.invalid:8",
        "&x.pe=192.0.2.1:0",
        "&tr=http://a.invalid/%0A",
        "&tr=udp://a.invalid",
        "&ws=file:///tmp/a",
        "&tr=http://a.invalid/%00",
    ] {
        let (magnet, list) = Magnet::extract(&format!("{ONE}{suffix}")).expect("identity");
        assert_eq!(magnet.into_topics(), ONE);
        assert!(list.entries().is_empty());
        assert_eq!(list.discarded(), 1);
    }
}

#[test]
fn malformed_topics_and_query_structure_always_reject_the_magnet() {
    for suffix in [
        "&xt=urn:btih:bad",
        "&xt=urn:btih:AERUKZ4JAERUKZ4JAERUKZ4JAERUKZ4J",
        "&xt=%",
        "&tr=http://a.invalid/#fragment",
        "&&xt=URN:BTIH:0123456789012345678901234567890123456789&&",
        "&&xt=URN:BTMH:1320bad",
        "&&xt=urn:btih:bad%26xt=urn:btmh:1220",
        "&&xt=&&",
        "&&=bad&&",
        "&&tr&&",
        "&=bad",
        "&tr",
    ] {
        assert_eq!(
            Magnet::extract(&format!("{ONE}{suffix}")).err(),
            Some(SourceError::Invalid)
        );
    }
    for uri in [
        "magnet:?&&&",
        "magnet:?ws=http://a.invalid",
        "magnet:?xt=",
        "magnet:?xt=urn:btih:0000000000000000000000000000000000000000",
        "magnet:?xt=urn:btih:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "magnet:?xt=urn:btih:AERUKZ4JAERUKZ4JAERUKZ4JAERUKZ4=",
        "magnet:?xt=urn:btih:AERUKZ4JAERUKZ4JAERUKZ4JAERUKZ40",
        "magnet:?xt=urn:btih:AERUKZ4JAERUKZ4JAERUKZ4JAERUKZ4",
        "magnet:?xt=urn:btih:AERUKZ4JAERUKZ4JAERUKZ4JAERUKZ4JA",
    ] {
        assert_eq!(Magnet::extract(uri).err(), Some(SourceError::Invalid));
    }
}

#[test]
fn raw_field_and_decoded_byte_limits_are_separate_and_count_duplicates() {
    let name = format!("{ONE}&dn=");
    let full = format!("{name}{}", "x".repeat(MAX_MAGNET_BYTES - name.len()));
    let many = format!("{ONE}{}", "&dn=x".repeat(MAX_MAGNET_FIELDS - 1));
    let url = format!(
        "{ONE}&tr={SEED}{}",
        "%61".repeat(MAX_SOURCE_BYTES - SEED.len())
    );
    let duplicates = format!("{ONE}{}", format!("&ws={SEED}").repeat(MAX_SOURCES));
    let invalid = format!("{ONE}{}", "&tr=%zz".repeat(MAX_SOURCES));
    let overlong_invalid = format!("{ONE}&tr=%zz{}", "x".repeat(MAX_SOURCE_BYTES - 3));
    for (value, suffix) in [
        (full, "x"),
        (many, "&dn=x"),
        (url, "%61"),
        (duplicates, "&ws=https://a.invalid"),
        (invalid, "&ws=https://a.invalid"),
        (overlong_invalid, "x"),
    ] {
        assert!(Magnet::extract(&value).is_ok());
        assert_eq!(
            Magnet::extract(&format!("{value}{suffix}")).err(),
            Some(SourceError::Limit)
        );
    }
}
