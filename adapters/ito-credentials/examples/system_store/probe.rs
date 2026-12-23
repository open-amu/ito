//! Store only a synthetic ciphertext and its replay evidence between starts.
//! The disposable host owns the system vault and tears it down after the run.

#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "linux")]
mod linux;

use ito_credentials::{KeySlot, KeyStore, KeyVersion, Vault};
use ito_domain::{SourceId, TaskId};
use ito_ports::{
    sources::{
        SealedEntry, SealedSources, SourceBinding, SourceContext, SourceError, SourceKind,
        SourceList, SourceVault,
    },
    store::ProfileId,
};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const VERSION: KeyVersion = KeyVersion::new(1).expect("version");
const NEXT: KeyVersion = KeyVersion::new(2).expect("version");
const TRACKER: &str = "https://fixture.invalid/announce?passkey=synthetic";

#[cfg(target_os = "linux")]
fn host() -> (PathBuf, impl KeyStore) {
    let home = env::current_dir().expect("temporary home");
    assert_eq!(env::var_os("HOME").as_deref(), Some(home.as_os_str()));
    assert!(
        home.file_name()
            .expect("sandbox")
            .to_string_lossy()
            .starts_with("ito-store-")
    );
    assert!(env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some());
    let store =
        ito_credentials::SecretServiceStore::new("default", &home).expect("isolated service");
    (home, store)
}

#[cfg(target_os = "windows")]
fn host() -> (PathBuf, impl KeyStore) {
    let home = env::current_dir().expect("temporary directory");
    assert!(
        home.file_name()
            .expect("sandbox")
            .to_string_lossy()
            .starts_with("ito-store-")
    );
    let store = ito_credentials::UserDataProtection::new(&home).expect("private user vault");
    (home, store)
}

#[cfg(target_os = "ios")]
fn host() -> (PathBuf, impl KeyStore) {
    let dir = PathBuf::from(env::var_os("HOME").expect("simulator home")).join("Documents");
    (dir, ito_credentials::DataProtectionKeychain)
}

fn provision(store: &dyn KeyStore, dir: &Path, owner: SourceBinding, list: &SourceList) {
    let vault = Vault::new(store, owner.profile, VERSION);
    assert_eq!(vault.tag(owner, list), Err(SourceError::KeyUnavailable));
    vault.provision().expect("explicit provisioning");
    let tag = vault.tag(owner, list).expect("replay tag");
    let context = SourceContext {
        binding: owner,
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
            .load(owner.profile, KeySlot::Encryption(NEXT))
            .is_err()
    );
    assert!(
        store
            .load(ProfileId::new(1).expect("foreign"), KeySlot::Replay)
            .is_err()
    );
    let mut frame = tag.to_vec();
    frame.extend(ciphertext);
    fs::write(dir.join("frame"), frame).expect("frame");
    fs::write(dir.join("ready"), b"1").expect("ready");
    loop {
        std::thread::park();
    }
}

pub(super) fn run() {
    #[cfg(target_os = "ios")]
    std::panic::set_hook(Box::new(|info| {
        if let (Some(home), Some(location)) = (env::var_os("HOME"), info.location()) {
            let _ = fs::write(
                PathBuf::from(home).join("Documents/failed"),
                location.line().to_string(),
            );
        }
    }));
    let role = env::var("ITO_ISOLATED_STORE_TEST").expect("explicit fixture role");
    assert!(matches!(role.as_str(), "provision" | "verify"));
    let (dir, store) = host();
    let profile = env::var("ITO_TEST_PROFILE")
        .expect("random fixture profile")
        .parse::<u64>()
        .expect("profile");
    assert!(profile > 1);
    let owner = SourceBinding {
        profile: ProfileId::new(profile).expect("profile"),
        task: TaskId::new(17).expect("task"),
        source: SourceId::new(23).expect("source"),
    };
    let mut list = SourceList::new();
    list.push(SourceKind::Tracker, 0, TRACKER).expect("fixture");
    if role == "provision" {
        provision(&store, &dir, owner, &list);
    }
    let frame = fs::read(dir.join("frame")).expect("original envelope");
    let (tag, ciphertext) = frame.split_at(32);
    let entry =
        SealedEntry::new(SourceKind::Tracker, 0, ciphertext.to_vec()).expect("protected item");
    let original =
        SealedSources::new(owner, tag.try_into().expect("tag"), vec![entry]).expect("set");
    let vault = Vault::new(&store, owner.profile, NEXT);
    vault.verify(&original).expect("after forced death");
    #[cfg(target_os = "linux")]
    linux::readers_share_the_collection_and_fence_rotation(&dir, &store, &original);
    vault.rotate().expect("rotate");
    vault.verify(&original).expect("keep old slots");
    #[cfg(target_os = "ios")]
    ios::retained_and_rotated_slots_require_unlock();
    assert!(vault.tag(owner, &list).expect("stable replay") == *original.tag());
    let fresh = vault
        .seal(original.context(1).expect("slot"), TRACKER)
        .expect("new envelope");
    assert!(fresh != ciphertext);
    fs::write(dir.join("verified"), b"1").expect("verified");
}
