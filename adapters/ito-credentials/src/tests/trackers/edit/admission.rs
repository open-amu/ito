//! Validate edits before sealing, including an explicit empty batch
//! and the full source limit shared with non-tracker roles.

use super::*;
use ito_domain::SourcePrivacy::{DeclaredPublic, Unknown};

#[test]
fn a_missing_write_key_after_authentication_never_returns_a_partial_change() {
    struct Locked;
    impl KeyStore for Locked {
        fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
            if slot == KeySlot::Encryption(NEXT) {
                return Err(SourceError::KeyUnavailable);
            }
            Keys::default().load(profile, slot)
        }

        fn insert(&self, _: ProfileId, _: KeySlot, _: &SecretKey) -> Result<(), SourceError> {
            panic!("no fallback to provisioning")
        }
    }
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let initial = original(&vault);
    let locked = Vault::new(&Locked, OWNER.profile, NEXT);
    assert_eq!(
        locked.edit_trackers(OWNER, Some(&initial), Public, Remove(FIRST)),
        Err(SourceError::KeyUnavailable)
    );
    vault.verify(&initial).expect("unchanged original");
}

#[test]
fn empty_unverified_and_foreign_inputs_never_authorize_a_write() {
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let saved = vault
        .edit_trackers(OWNER, None, Public, Add(TRACKER))
        .expect("first")
        .expect("tracker");
    assert_eq!(
        vault.edit_trackers(OWNER, Some(&saved), Public, Remove(FIRST)),
        Ok(None)
    );
    assert_eq!(
        vault.edit_trackers(OWNER, None, Public, Remove(FIRST)),
        Err(SourceError::Invalid)
    );
    for privacy in [Unknown, DeclaredPublic, Private] {
        assert_eq!(
            vault.edit_trackers(OWNER, None, privacy, Add(TRACKER)),
            Err(SourceError::Invalid)
        );
    }
    for foreign in [
        SourceBinding {
            task: TaskId::new(2).expect("foreign"),
            ..OWNER
        },
        SourceBinding {
            source: SourceId::new(2).expect("foreign"),
            ..OWNER
        },
        SourceBinding {
            profile: ProfileId::new(2).expect("foreign"),
            ..OWNER
        },
    ] {
        assert_eq!(
            vault.edit_trackers(foreign, Some(&saved), Public, Remove(FIRST)),
            Err(REJECT)
        );
    }
    let reader = Vault::reader(&keys, OWNER.profile);
    assert_eq!(
        reader.edit_trackers(OWNER, Some(&saved), Public, Remove(FIRST)),
        Err(SourceError::KeyUnavailable)
    );
}

#[test]
fn an_edit_bounds_all_sources_and_rejects_an_unsafe_new_target() {
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let mut list = input();
    for index in 1..MAX_SOURCES {
        list.push(
            SourceKind::HttpSeed,
            0,
            &format!("https://seed.invalid/{index}"),
        )
        .expect("seed");
    }
    let full = attach(&vault, &list);
    assert_eq!(
        vault
            .edit_trackers(OWNER, Some(&full), Public, Add(TRACKER))
            .expect("no change")
            .as_ref(),
        Some(&full)
    );
    assert_eq!(
        vault.edit_trackers(OWNER, Some(&full), Public, Add(OTHER)),
        Err(SourceError::Limit)
    );
    let mut url = String::from("https://announce.invalid/");
    url.push_str(&"x".repeat(MAX_SOURCE_BYTES - url.len()));
    assert!(
        vault
            .edit_trackers(
                OWNER,
                Some(&full),
                Public,
                Replace {
                    ordinal: FIRST,
                    url: &url
                }
            )
            .is_ok()
    );
    url.push('x');
    assert_eq!(
        vault.edit_trackers(OWNER, None, Public, Add(&url)),
        Err(SourceError::Limit)
    );
    for url in [
        "ftp://tracker.invalid",
        "http://tracker.invalid:22",
        "https://tracker.invalid/?peer_id=other",
        "udp://tracker.invalid",
    ] {
        assert_eq!(
            vault.edit_trackers(OWNER, None, Public, Add(url)),
            Err(SourceError::Invalid)
        );
    }
}
