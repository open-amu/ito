//! Exercise the host boundary with fixed synthetic key slots. Independent
//! admissions must agree on replay but never reuse the same ciphertext.

mod integrity;
mod trackers;
mod v1;

use super::*;
use ito_domain::{SourceId, TaskId};
use ito_ports::{
    sources::{
        MAX_SOURCE_BYTES, MAX_SOURCES, SealedEntry, SealedSources, SourceBinding, SourceContext,
        SourceError, SourceKind, SourceList, SourceVault,
    },
    store::ProfileId,
};
use std::cell::Cell;

const VERSION: KeyVersion = KeyVersion::new(1).expect("first");
const NEXT: KeyVersion = KeyVersion::new(u64::MAX).expect("last");
const OWNER: SourceBinding = SourceBinding {
    profile: ProfileId::new(7).expect("profile"),
    task: TaskId::new(31).expect("task"),
    source: SourceId::new(9).expect("source"),
};
const TRACKER: &str = "https://announce.invalid/fixture?opaque=%2f";
const REJECT: SourceError = SourceError::ProtectionFailed;

// Return identical encryption key bytes for both slots and profiles. This
// makes the test depend on the authenticated context, even for key aliases.
#[derive(Default)]
struct Keys {
    lookups: Cell<usize>,
}

impl KeyStore for Keys {
    fn load(&self, _: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        self.lookups.set(self.lookups.get() + 1);
        match slot {
            KeySlot::Replay => Ok(SecretKey::new([1; 32])),
            KeySlot::Encryption(_) => Ok(SecretKey::new([2; 32])),
        }
    }

    fn insert(&self, _: ProfileId, _: KeySlot, _: &SecretKey) -> Result<(), SourceError> {
        panic!("loading and sealing must never write keys")
    }
}

fn input() -> SourceList {
    let mut list = SourceList::new();
    list.push(SourceKind::Tracker, 1, TRACKER).expect("input");
    list
}

fn attach(vault: &Vault<'_>, list: &SourceList) -> SealedSources {
    vault
        .seal_sources(OWNER, list, vault.tag(OWNER, list).expect("tag"))
        .expect("seal")
}

#[test]
fn two_admissions_have_a_stable_tag_and_independent_envelopes() {
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let a = attach(&vault, &input());
    let b = attach(&vault, &input());
    assert!(a.tag() == b.tag());
    assert_ne!(a, b);
    assert_eq!(vault.verify(&a), Ok(()));
    assert_eq!(vault.verify(&b), Ok(()));
    assert!(KeyVersion::new(0).is_none());
    let rotated = Vault::new(&keys, OWNER.profile, NEXT);
    let latest = attach(&rotated, &input());
    assert!(a.tag() == latest.tag());
    assert_eq!(rotated.verify(&a), Ok(()));
    assert_eq!(vault.verify(&latest), Ok(()));
}

#[test]
fn a_full_batch_reads_each_key_once_per_operation_and_never_caches_across_calls() {
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let mut list = SourceList::new();
    for i in 0..MAX_SOURCES {
        let mut url = format!("https://seed-{i}.invalid/");
        url.push_str(&"x".repeat(MAX_SOURCE_BYTES - url.len()));
        list.push(SourceKind::WebSeed, 0, &url).expect("full entry");
    }
    let saved = attach(&vault, &list);
    assert_eq!(saved.entries().len(), MAX_SOURCES);
    assert_eq!(keys.lookups.take(), 2);
    for _ in 0..2 {
        vault.verify(&saved).expect("all slots");
        assert_eq!(keys.lookups.take(), 2);
    }
    let over = "x".repeat(MAX_SOURCE_BYTES + 1);
    let context = saved.context(1).expect("first");
    assert_eq!(vault.seal(context, &over), Err(SourceError::Limit));
    assert_eq!(
        vault.seal(context, "ftp://host.invalid"),
        Err(SourceError::Invalid)
    );
    assert_eq!(keys.lookups.take(), 0);
}

#[test]
fn an_interrupted_first_provision_can_finish_without_replacing_the_replay_key() {
    #[derive(Default)]
    struct Interrupted {
        replay: Cell<bool>,
        attempts: Cell<usize>,
    }
    impl KeyStore for Interrupted {
        fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
            assert_eq!((profile, slot), (OWNER.profile, KeySlot::Replay));
            self.replay
                .get()
                .then(|| SecretKey::new([3; 32]))
                .ok_or(SourceError::KeyUnavailable)
        }
        fn insert(&self, _: ProfileId, slot: KeySlot, _: &SecretKey) -> Result<(), SourceError> {
            match slot {
                KeySlot::Replay => assert!(!self.replay.replace(true)),
                KeySlot::Encryption(version) => {
                    assert_eq!(version, VERSION);
                    self.attempts.set(self.attempts.get() + 1);
                    if self.attempts.get() == 1 {
                        return Err(SourceError::KeyUnavailable);
                    }
                }
            }
            Ok(())
        }
    }
    let keys = Interrupted::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    assert_eq!(vault.rotate(), Err(SourceError::KeyUnavailable));
    assert_eq!(keys.attempts.get(), 0);
    assert_eq!(vault.provision(), Err(SourceError::KeyUnavailable));
    assert!(keys.replay.get());
    assert_eq!(vault.rotate(), Ok(()));
    assert_eq!(keys.attempts.get(), 2);
}

#[test]
fn reading_an_old_batch_needs_no_current_write_version_and_cannot_create_a_slot() {
    let keys = Keys::default();
    let list = input();
    let batch = attach(&Vault::new(&keys, OWNER.profile, NEXT), &list);
    let reader = Vault::reader(&keys, OWNER.profile);
    reader.verify(&batch).expect("authenticated version");
    let tag = reader.tag(OWNER, &list).expect("stable replay");
    assert_eq!(&tag, batch.tag());
    assert_eq!(reader.rotate(), Err(SourceError::KeyUnavailable));
    assert_eq!(reader.provision(), Err(SourceError::KeyUnavailable));
    assert_eq!(
        reader.seal_sources(OWNER, &list, tag).err(),
        Some(SourceError::KeyUnavailable)
    );
}
