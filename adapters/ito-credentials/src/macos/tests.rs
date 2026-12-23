//! An empty keychain must not borrow another's entries. A killed owner
//! must leave both the stable tag and the original envelope usable.

mod process;

use super::*;
use crate::{KeyVersion, Vault};
use ito_domain::{SourceId, TaskId};
use ito_ports::sources::{
    SealedEntry, SealedSources, SourceBinding, SourceContext, SourceKind, SourceList, SourceVault,
};
use security_framework::os::macos::keychain::CreateOptions;
use std::path::Path;

const FIXTURE: &str = "fixture.keychain";
const PASSWORD: &str = "synthetic-test-only";
const TRACKER: &str = "https://fixture.invalid/announce?passkey=synthetic";
const VERSION: KeyVersion = KeyVersion::new(1).expect("version");
const NEXT: KeyVersion = KeyVersion::new(2).expect("version");
const OWNER: SourceBinding = SourceBinding {
    profile: ProfileId::new(17).expect("profile"),
    task: TaskId::new(23).expect("task"),
    source: SourceId::new(42).expect("source"),
};

fn create(path: &Path) -> SecKeychain {
    CreateOptions::new()
        .password(PASSWORD)
        .prompt_user(false)
        .create(path)
        .expect("create isolated test keychain")
}

fn sources() -> SourceList {
    let mut list = SourceList::new();
    list.push(SourceKind::Tracker, 0, TRACKER).expect("fixture");
    list
}

fn provision(dir: &Path) -> Vec<u8> {
    let chain = create(&dir.join(FIXTURE));
    let store = Keychain::new(chain.clone());
    let vault = Vault::new(&store, OWNER.profile, VERSION);
    assert_eq!(
        vault.tag(OWNER, &sources()),
        Err(SourceError::KeyUnavailable)
    );
    vault.provision().expect("new profile");
    let tag = vault.tag(OWNER, &sources()).expect("tag");
    let context = SourceContext {
        binding: OWNER,
        ordinal: 1,
        count: 1,
        kind: SourceKind::Tracker,
        tier: 0,
        tag,
    };
    let ciphertext = vault.seal(context, TRACKER).expect("seal");
    assert_eq!(vault.provision(), Err(SourceError::KeyUnavailable));
    assert_eq!(vault.rotate(), Err(SourceError::KeyUnavailable));
    assert!(
        store
            .load(OWNER.profile, KeySlot::Encryption(NEXT))
            .is_err()
    );

    let other = Keychain::new(create(&dir.join("other.keychain")));
    assert!(matches!(
        other.load(OWNER.profile, KeySlot::Replay),
        Err(SourceError::KeyUnavailable)
    ));
    let foreign = ProfileId::new(18).expect("foreign profile");
    assert!(store.load(foreign, KeySlot::Replay).is_err());
    for (slot, length) in [(KeySlot::Replay, 31), (KeySlot::Encryption(VERSION), 33)] {
        chain
            .add_generic_password(SERVICE, &account(foreign, slot), &vec![0; length])
            .expect("malformed fixture");
        assert!(matches!(
            store.load(foreign, slot),
            Err(SourceError::KeyUnavailable)
        ));
    }

    // The parent only transports authenticated bytes, never a key.
    let mut frame = tag.to_vec();
    frame.extend(ciphertext);
    frame
}

fn verify(dir: &Path, frame: &[u8]) {
    let mut chain = SecKeychain::open(dir.join(FIXTURE)).expect("same private keychain");
    chain
        .unlock(Some(PASSWORD))
        .expect("explicit test password");
    let store = Keychain::new(chain);
    let (tag, ciphertext) = frame.split_at(32);
    let entry = SealedEntry::new(SourceKind::Tracker, 0, ciphertext.to_vec()).expect("entry");
    let saved = SealedSources::new(OWNER, tag.try_into().expect("tag"), vec![entry]).expect("set");
    let vault = Vault::new(&store, OWNER.profile, NEXT);
    vault.verify(&saved).expect("old reference before rotation");
    vault.rotate().expect("new version");
    vault.verify(&saved).expect("old reference after rotation");
    assert!(vault.tag(OWNER, &sources()).expect("stable replay") == *saved.tag());
    let new = vault
        .seal(saved.context(1).expect("slot"), TRACKER)
        .expect("rotate");
    assert!(new != ciphertext);
}

#[test]
fn independent_keychains_retain_source_authority_across_owner_death() {
    process::check(provision, verify);
}
