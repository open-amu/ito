//! A DPAPI slot must retain the first published key, reject misplaced or
//! incomplete files, and leave no temporary files after either insert outcome.

use super::UserDataProtection;
use crate::{KeySlot, KeyStore, KeyVersion, SecretKey, envelope};
use ito_domain::{SourceId, TaskId};
use ito_ports::{
    sources::{SourceBinding, SourceContext, SourceError, SourceKind},
    store::ProfileId,
};
use std::{fs, sync::Barrier, thread};
use tempfile::TempDir;

const PROFILE: ProfileId = ProfileId::new(17).expect("profile");
const KEY_VERSION: KeyVersion = KeyVersion::new(1).expect("first key");
const SLOT: KeySlot = KeySlot::Encryption(KEY_VERSION);

fn store(directory: &TempDir) -> UserDataProtection {
    UserDataProtection::new(directory.path()).expect("private test directory")
}

fn assert_only_slot(directory: &TempDir) {
    let mut entries = fs::read_dir(directory.path()).expect("read test directory");
    let slot = entries.next().expect("published slot").expect("entry");
    assert!(slot.file_type().expect("file type").is_file());
    assert!(slot.path() == store(directory).location(PROFILE, SLOT).0);
    assert!(
        entries.next().is_none(),
        "unexpected file after publication"
    );
}

#[test]
fn concurrent_inserts_preserve_only_the_winners_key() {
    let directory = tempfile::tempdir().expect("isolated slots");
    let first = store(&directory);
    let second = store(&directory);
    let keys = [SecretKey::new([1; 32]), SecretKey::new([2; 32])];
    let context = SourceContext {
        binding: SourceBinding {
            profile: PROFILE,
            task: TaskId::new(23).expect("task"),
            source: SourceId::new(42).expect("source"),
        },
        ordinal: 1,
        count: 1,
        kind: SourceKind::Tracker,
        tier: 0,
        tag: [3; 32],
    };
    // Seal before the race so neither writer can borrow the published key.
    let tracker = "https://fixture.invalid/announce";
    let ciphertexts = keys.each_ref().map(|key| {
        envelope::seal(context, tracker, KEY_VERSION, key).expect("seal synthetic source")
    });
    let start = Barrier::new(2);
    let insert = |writer: &UserDataProtection, key: &SecretKey| {
        start.wait();
        writer.insert(PROFILE, SLOT, key)
    };
    let outcomes = thread::scope(|scope| {
        let other = scope.spawn(|| insert(&second, &keys[1]));
        [
            insert(&first, &keys[0]),
            other.join().expect("second writer"),
        ]
    });
    assert_eq!(outcomes.iter().filter(|result| result.is_ok()).count(), 1);
    assert_only_slot(&directory);
    let saved = store(&directory).load(PROFILE, SLOT).expect("retained key");
    for (outcome, ciphertext) in outcomes.into_iter().zip(ciphertexts) {
        let opened = envelope::open(context, &ciphertext, KEY_VERSION, &saved);
        if outcome.is_ok() {
            assert!(opened.expect("winner's envelope").as_slice() == tracker.as_bytes());
        } else {
            assert_eq!(outcome, Err(SourceError::KeyUnavailable));
            assert!(matches!(opened, Err(SourceError::ProtectionFailed)));
        }
    }
}

#[test]
fn copied_blobs_are_rejected_in_other_slots_and_profiles() {
    let directory = tempfile::tempdir().expect("isolated slots");
    let provider = store(&directory);
    let key = SecretKey::new([4; 32]);
    provider.insert(PROFILE, SLOT, &key).expect("first slot");
    let original = provider.location(PROFILE, SLOT).0;
    let next = KeySlot::Encryption(KeyVersion::new(2).expect("next key"));
    let foreign = ProfileId::new(18).expect("another profile");
    for (profile, slot) in [(PROFILE, KeySlot::Replay), (PROFILE, next), (foreign, SLOT)] {
        let copy = provider.location(profile, slot).0;
        assert!(copy != original);
        fs::copy(&original, copy).expect("copy protected blob");
        assert!(matches!(
            provider.load(profile, slot),
            Err(SourceError::KeyUnavailable)
        ));
    }
    let saved = provider.load(PROFILE, SLOT).expect("original slot");
    assert!(saved.as_bytes() == key.as_bytes());
}

#[test]
fn empty_truncated_and_oversized_blobs_are_unavailable() {
    let directory = tempfile::tempdir().expect("isolated slots");
    let provider = store(&directory);
    let key = SecretKey::new([5; 32]);
    provider.insert(PROFILE, SLOT, &key).expect("valid slot");
    let path = provider.location(PROFILE, SLOT).0;
    let blob = fs::read(&path).expect("protected blob");
    provider
        .load(PROFILE, SLOT)
        .expect("valid before truncation");
    let (_, truncated) = blob.split_last().expect("nonempty blob");
    let mut oversized = blob.clone();
    oversized.resize(4097, 0);
    for invalid in [&[][..], truncated, &[0; 4096], &oversized] {
        fs::write(&path, invalid).expect("install invalid blob");
        assert!(matches!(
            provider.load(PROFILE, SLOT),
            Err(SourceError::KeyUnavailable)
        ));
        assert_eq!(
            provider.insert(PROFILE, SLOT, &key),
            Err(SourceError::KeyUnavailable)
        );
        assert!(fs::read(&path).expect("preserved blob") == invalid);
        assert_only_slot(&directory);
    }
}

#[test]
fn successful_insertion_leaves_only_the_slot_file() {
    let directory = tempfile::tempdir().expect("isolated slots");
    let key = SecretKey::new([6; 32]);
    store(&directory)
        .insert(PROFILE, SLOT, &key)
        .expect("new slot");
    assert_only_slot(&directory);
    let saved = store(&directory)
        .load(PROFILE, SLOT)
        .expect("published slot");
    assert!(saved.as_bytes() == key.as_bytes());
}
