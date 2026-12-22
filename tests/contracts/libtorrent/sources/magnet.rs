//! Percent decoding belongs to the source field, never to the query as a whole.

use super::*;
use ito_libtorrent::sources::{MAX_MAGNET_BYTES, MAX_MAGNET_FIELDS};
use ito_ports::sources::{MAX_SOURCE_BYTES, MAX_SOURCES};

const ONE: &str = "magnet:?xt=urn:btih:0123456789012345678901234567890123456789";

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
fn a_bad_source_cannot_downgrade_to_an_anonymous_magnet() {
    for suffix in [
        "&tr=",
        "&tr=%",
        "&ws=%2",
        "&ws=%xz",
        "&tr=%ff",
        "&x.pe=example.invalid:8",
        "&x.pe=192.0.2.1:0",
        "&tr=http://a.invalid/%0A",
        "&xt=urn:btih:bad",
        "&tr=udp://a.invalid",
        "&tr=http://a.invalid/#fragment",
        "&ws=file:///tmp/a",
        "&tr=http://a.invalid/%00",
        "&",
    ] {
        assert_eq!(
            Magnet::extract(&format!("{ONE}{suffix}")).err(),
            Some(SourceError::Invalid)
        );
    }
    for uri in [
        "magnet:?ws=http://a.invalid",
        "magnet:?xt=",
        "magnet:?xt=urn:btih:0000000000000000000000000000000000000000",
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
    for (value, suffix) in [
        (full, "x"),
        (many, "&dn=x"),
        (url, "%61"),
        (duplicates, "&ws=https://a.invalid"),
    ] {
        assert!(Magnet::extract(&value).is_ok());
        assert_eq!(
            Magnet::extract(&format!("{value}{suffix}")).err(),
            Some(SourceError::Limit)
        );
    }
}
