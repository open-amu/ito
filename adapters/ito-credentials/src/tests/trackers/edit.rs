//! Changing one tracker cannot transfer another slot's authority or
//! alter the replay commitment of an existing admission.

mod admission;

use super::*;
use TrackerEdit::{Add, Remove, Replace};
use ito_domain::SourcePrivacy::{Private, Public};
use std::num::NonZeroU16;

const FIRST: NonZeroU16 = NonZeroU16::MIN;
const SECOND: NonZeroU16 = NonZeroU16::new(2).expect("second");
const THIRD: NonZeroU16 = NonZeroU16::new(3).expect("third");
const OTHER: &str = "https://other.invalid:8443/path?opaque=secret";
const FILES: &str = "https://seed.invalid/files";
const NEW: &str = "HTTPS://ANNOUNCE.invalid:443/new?opaque=changed";

fn original(vault: &Vault<'_>) -> SealedSources {
    let mut list = input();
    list.push(SourceKind::WebSeed, 0, FILES).expect("seed");
    list.push(SourceKind::Tracker, 4, OTHER).expect("other");
    attach(vault, &list)
}

fn matches(vault: &Vault<'_>, sealed: &SealedSources, entries: &[(SourceKind, u16, &str)]) {
    let mut expected = SourceList::new();
    for &(kind, tier, url) in entries {
        expected.push(kind, tier, url).expect("unique entry");
    }
    assert_eq!(sealed.binding(), OWNER);
    assert_eq!(sealed.entries().len(), entries.len());
    assert!(sealed.tag() == &vault.tag(OWNER, &expected).expect("ordinary tag"));
    vault.verify(sealed).expect("ordinary authentication");
    assert!(!format!("{sealed:?}").contains("invalid"));
}

#[test]
fn replacing_only_the_scheme_spelling_changes_the_batch_but_keeps_its_clock() {
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let saved = attach(&vault, &input());
    let url = TRACKER.replacen("https", "HTTPS", 1);
    let changed = vault
        .edit_trackers(
            OWNER,
            Some(&saved),
            Public,
            Replace {
                ordinal: FIRST,
                url: &url,
            },
        )
        .expect("edit")
        .expect("replacement");
    matches(&vault, &changed, &[(SourceKind::Tracker, 1, &url)]);
    assert!(changed.tag() != saved.tag());
    let clock = |batch| {
        vault
            .tracker_sites(TrackerSources::Initial(batch))
            .expect("verified")[0]
            .key
    };
    assert!(clock(&changed) == clock(&saved));
}

#[test]
fn a_single_edit_loads_each_required_key_once_and_keeps_none_after_a_call() {
    let keys = Keys::default();
    let initial = Vault::new(&keys, OWNER.profile, VERSION);
    let saved = original(&initial);
    let rotated = Vault::new(&keys, OWNER.profile, NEXT);
    keys.lookups.take();
    for (vault, required) in [(&initial, 2), (&rotated, 3), (&initial, 2)] {
        vault
            .edit_trackers(OWNER, Some(&saved), Public, Remove(FIRST))
            .expect("rebuild");
        assert_eq!(keys.lookups.take(), required);
    }
}

#[test]
fn public_edits_preserve_all_other_slots_and_their_roles_after_rotation() {
    use SourceKind::{Tracker, WebSeed};
    let keys = Keys::default();
    let initial = Vault::new(&keys, OWNER.profile, VERSION);
    let saved = original(&initial);
    let vault = Vault::new(&keys, OWNER.profile, NEXT);
    let added = vault
        .edit_trackers(OWNER, Some(&saved), Public, Add(FILES))
        .expect("edit")
        .expect("added tracker");
    matches(
        &vault,
        &added,
        &[
            (Tracker, 1, TRACKER),
            (WebSeed, 0, FILES),
            (Tracker, 4, OTHER),
            (Tracker, 0, FILES),
        ],
    );
    assert!(
        added
            .entries()
            .iter()
            .all(|entry| envelope::version(entry.ciphertext()) == Ok(NEXT))
    );
    let changed = vault
        .edit_trackers(
            OWNER,
            Some(&added),
            Public,
            Replace {
                ordinal: FIRST,
                url: NEW,
            },
        )
        .expect("edit")
        .expect("replacement");
    matches(
        &vault,
        &changed,
        &[
            (Tracker, 1, NEW),
            (WebSeed, 0, FILES),
            (Tracker, 4, OTHER),
            (Tracker, 0, FILES),
        ],
    );
    let removed = vault
        .edit_trackers(OWNER, Some(&changed), Public, Remove(FIRST))
        .expect("edit")
        .expect("remaining entries");
    matches(
        &vault,
        &removed,
        &[
            (WebSeed, 0, FILES),
            (Tracker, 4, OTHER),
            (Tracker, 0, FILES),
        ],
    );
    matches(
        &initial,
        &saved,
        &[
            (Tracker, 1, TRACKER),
            (WebSeed, 0, FILES),
            (Tracker, 4, OTHER),
        ],
    );
}

#[test]
fn a_duplicate_edit_preserves_bytes_and_a_collision_cannot_remove_another_slot() {
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let saved = original(&vault);
    for edit in [
        Add(TRACKER),
        Replace {
            ordinal: FIRST,
            url: TRACKER,
        },
    ] {
        assert_eq!(
            vault
                .edit_trackers(OWNER, Some(&saved), Public, edit)
                .expect("same")
                .as_ref(),
            Some(&saved)
        );
    }
    for edit in [
        Replace {
            ordinal: FIRST,
            url: OTHER,
        },
        Replace {
            ordinal: THIRD,
            url: TRACKER,
        },
        Replace {
            ordinal: SECOND,
            url: NEW,
        },
        Remove(SECOND),
        Remove(NonZeroU16::MAX),
    ] {
        assert_eq!(
            vault.edit_trackers(OWNER, Some(&saved), Public, edit),
            Err(SourceError::Invalid)
        );
    }
    for edit in [
        Add(NEW),
        Replace {
            ordinal: FIRST,
            url: NEW,
        },
    ] {
        let debug = format!("{edit:?}");
        for field in ["ANNOUNCE", "invalid", "opaque", "changed"] {
            assert!(!debug.contains(field));
        }
    }
}

#[test]
fn private_edits_require_the_same_https_host_port_and_slot() {
    use SourceKind::{Tracker, WebSeed};
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let saved = original(&vault);
    let replace =
        |ordinal, url| vault.edit_trackers(OWNER, Some(&saved), Private, Replace { ordinal, url });
    let renewed = replace(FIRST, NEW)
        .expect("same HTTPS origin")
        .expect("replacement");
    matches(
        &vault,
        &renewed,
        &[(Tracker, 1, NEW), (WebSeed, 0, FILES), (Tracker, 4, OTHER)],
    );
    assert!(replace(THIRD, "https://OTHER.invalid:8443/fresh").is_ok());
    for url in [
        "https://announce.invalid:8443/new",
        "https://announce.invalid.other.invalid/new",
        "https://announce.invalid@other.invalid/new",
        "https://announce.invalid/new?info_hash=foreign",
        "http://announce.invalid/new",
        "udp://announce.invalid:8443/new",
        OTHER,
    ] {
        assert_eq!(replace(FIRST, url), Err(SourceError::Invalid));
    }
    assert_eq!(
        replace(THIRD, "https://other.invalid/new"),
        Err(SourceError::Invalid)
    );
    assert_eq!(replace(SECOND, FILES), Err(SourceError::Invalid));
    for edit in [Add(TRACKER), Remove(FIRST)] {
        assert_eq!(
            vault.edit_trackers(OWNER, Some(&saved), Private, edit),
            Err(SourceError::Invalid)
        );
    }
    for url in ["http://announce.invalid/", "https://192.0.2.1/path"] {
        let mut list = SourceList::new();
        list.push(Tracker, 0, url).expect("source");
        let batch = attach(&vault, &list);
        assert_eq!(
            vault.edit_trackers(
                OWNER,
                Some(&batch),
                Private,
                Replace {
                    ordinal: FIRST,
                    url
                }
            ),
            Err(SourceError::Invalid)
        );
    }
}
