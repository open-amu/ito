//! Domain visibility requires every slot and the correct namespace.
//! A transport refusal must not erase an existing slot from discovery.

use super::*;
use ito_domain::ManifestId;
use ito_ports::sources::SealedMetadata;

fn timing(url: &str) -> (ito_ports::network::TrackerKey, [u8; 32]) {
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let mut list = SourceList::new();
    list.push(SourceKind::Tracker, 0, url).expect("tracker");
    let batch = attach(&vault, &list);
    let sites = vault
        .tracker_sites(TrackerSources::Initial(&batch))
        .expect("verified");
    (sites[0].key, *batch.tag())
}

#[test]
fn changing_case_or_default_ports_keeps_the_tracker_interval_but_changes_replay() {
    let (key, tag) = timing("http://site.invalid/?opaque=One");
    for alias in [
        "HTTP://site.invalid/?opaque=One",
        "http://SITE.invalid/?opaque=One",
        "http://site.invalid.:080/?opaque=One",
        "http://site.invalid?opaque=One",
        "http://site.invalid/?opaque=One&",
    ] {
        let (same, distinct) = timing(alias);
        assert!(key == same);
        assert!(tag != distinct);
    }
    assert!(timing("https://site.invalid").0 == timing("HTTPS://Site.invalid:443/?").0);
}

#[test]
fn the_default_udp_target_cannot_reset_an_announcement_interval() {
    let (key, tag) = timing("udp://site.invalid:4200");
    let (same, distinct) = timing("udp://site.invalid:4200/announce");
    assert!(key == same);
    assert!(tag != distinct);
    assert!(key == timing("UDP://SITE.invalid:04200").0);
}

#[test]
fn timing_cannot_move_between_personal_queries_paths_ports_or_protocols() {
    let key = timing("https://site.invalid/Ask?opaque=One").0;
    for other in [
        "https://site.invalid/Ask?opaque=one",
        "https://site.invalid/ask?opaque=One",
        "https://site.invalid:4200/Ask?opaque=One",
        "https://other.invalid/Ask?opaque=One",
        "http://site.invalid/Ask?opaque=One",
    ] {
        assert!(key != timing(other).0);
    }
    let udp = timing("udp://site.invalid:4200/announce").0;
    assert!(udp != timing("udp://site.invalid:4200/announce?opaque=One").0);
    assert!(udp != timing("udp://site.invalid:4200/Announce").0);
    assert!(udp != timing("udp://site.invalid:4200/").0);
    assert!(udp != timing("http://site.invalid:4200/announce").0);
    // An empty display domain must not merge literal or single-label sites.
    assert!(timing("http://192.0.2.1").0 != timing("http://192.0.2.2").0);
    assert!(timing("http://one").0 != timing("http://two").0);
    assert!(timing("http://[::1]").0 != timing("http://[::2]").0);
}

#[test]
fn the_same_address_survives_a_new_ordinal_tier_and_encryption_version_only_for_its_task() {
    let keys = Keys::default();
    let first = Vault::new(&keys, OWNER.profile, VERSION);
    let initial = attach(&first, &input());
    let rotated = Vault::new(&keys, OWNER.profile, NEXT);
    let mut reordered = SourceList::new();
    reordered
        .push(
            SourceKind::Tracker,
            0,
            "https://announce.invalid/fixture?opaque=other",
        )
        .expect("same domain");
    reordered
        .push(SourceKind::Tracker, 22, TRACKER)
        .expect("moved");
    let later = attach(&rotated, &reordered);
    let other = SourceBinding {
        task: TaskId::new(44).expect("different task"),
        ..OWNER
    };
    let foreign = rotated
        .seal_sources(other, &input(), rotated.tag(other, &input()).expect("tag"))
        .expect("foreign");
    let read = |batch| {
        rotated
            .tracker_sites(TrackerSources::Initial(batch))
            .expect("sites")
    };
    keys.lookups.take();
    let old = read(&initial);
    let new = read(&later);
    assert_eq!(keys.lookups.take(), 4);
    assert!(old[0].key == new[1].key);
    assert!(old[0].key != new[0].key);
    assert!(old[0].key != read(&foreign)[0].key);
}

#[test]
fn sites_expose_only_domains_and_preserve_unusable_or_literal_slots() {
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let mut list = input();
    list.push(SourceKind::WebSeed, 0, "https://seed.invalid/only")
        .expect("seed");
    for url in [
        "HTTP://ExAmple.invalid.:8080/a?hidden=private",
        "UDP://192.0.2.1:6881/announce",
        "https://[2001:db8::1]:8443/private",
        "https://single/private",
        "https://other.invalid:22?key=private",
    ] {
        list.push(SourceKind::Tracker, 3, url).expect("tracker");
    }
    let initial = attach(&vault, &list);
    let manifest = ManifestId::new(5).expect("manifest");
    let tag = vault.metadata_tag(OWNER, manifest, &list).expect("tag");
    let metadata = SealedMetadata::new(
        manifest,
        vault.seal_sources(OWNER, &list, tag).expect("sealed"),
    )
    .expect("metadata");
    let reader = Vault::reader(&keys, OWNER.profile);
    for sources in [
        TrackerSources::Initial(&initial),
        TrackerSources::Metadata(&metadata),
    ] {
        let sites = reader.tracker_sites(sources).expect("complete list");
        use TrackerProtocol::{Http, Https, Udp};
        assert_eq!(
            sites
                .iter()
                .map(|site| (site.ordinal.get(), site.domain.as_str(), site.protocol))
                .collect::<Vec<_>>(),
            [
                (1, "announce.invalid", Https),
                (3, "example.invalid", Http),
                (4, "", Udp),
                (5, "", Https),
                (6, "", Https),
                (7, "other.invalid", Https),
            ]
        );
        let debug = format!("{sites:?}");
        for field in [
            "invalid", "192.", "2001:", "private", "opaque", "hidden", "8080",
        ] {
            assert!(!debug.contains(field));
        }
    }
    assert_eq!(
        reader.tracker_sites(TrackerSources::Initial(metadata.sources())),
        Err(REJECT)
    );
    assert_eq!(
        vault.edit_trackers(
            OWNER,
            Some(metadata.sources()),
            ito_domain::SourcePrivacy::Public,
            TrackerEdit::Add(TRACKER)
        ),
        Err(REJECT)
    );
}

#[test]
fn an_invalid_last_slot_or_tag_withholds_all_domains_and_edits() {
    use ito_domain::SourcePrivacy;
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let mut list = input();
    list.push(SourceKind::WebSeed, 0, "https://seed.invalid/only")
        .expect("seed");
    let sealed = attach(&vault, &list);
    let mut damaged = sealed.entries()[1].ciphertext().to_vec();
    *damaged.last_mut().expect("ciphertext") ^= 1;
    let bad_slot = SealedSources::new(
        OWNER,
        *sealed.tag(),
        vec![
            SealedEntry::new(
                SourceKind::Tracker,
                1,
                sealed.entries()[0].ciphertext().to_vec(),
            )
            .expect("first"),
            SealedEntry::new(SourceKind::WebSeed, 0, damaged).expect("damaged last"),
        ],
    )
    .expect("batch");
    let bad_tag = vault.seal_sources(OWNER, &list, [0; 32]).expect("slots");
    for damaged in [bad_slot, bad_tag] {
        assert_eq!(
            vault.tracker_sites(TrackerSources::Initial(&damaged)),
            Err(REJECT)
        );
        for edit in [
            TrackerEdit::Add(TRACKER),
            TrackerEdit::Remove(std::num::NonZeroU16::MIN),
        ] {
            assert_eq!(
                vault.edit_trackers(OWNER, Some(&damaged), SourcePrivacy::Public, edit),
                Err(REJECT)
            );
        }
    }
}
