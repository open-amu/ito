//! An insertion can succeed even when the provider returns an error.
//! Only a confirmed, published version may protect later admissions.

use super::*;
use ito_contracts::{Database, Totals};
use ito_credentials::Vault;
use ito_ports::sources::SourceStore;
use ito_profile::ProfileError;

const CLOSE: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Uncertain {
    keys: Keys,
    lose_reply: AtomicBool,
    abandoned: Mutex<Option<KeyVersion>>,
}

impl KeyStore for Uncertain {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        self.keys.load(profile, slot)
    }

    fn insert(
        &self,
        profile: ProfileId,
        slot: KeySlot,
        key: &SecretKey,
    ) -> Result<(), SourceError> {
        self.keys.insert(profile, slot, key)?;
        if let KeySlot::Encryption(candidate) = slot
            && self.lose_reply.swap(false, Ordering::AcqRel)
        {
            *self.abandoned.lock().expect("interrupted version") = Some(candidate);
            return Err(SourceError::KeyUnavailable);
        }
        Ok(())
    }
}

// Keep the vault's authenticated reference opaque. Allow only the expected
// historical version for each record, so a rewrite cannot go unnoticed.
struct Only<'a>(&'a Keys, KeyVersion);

impl KeyStore for Only<'_> {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        if let KeySlot::Encryption(version) = slot {
            assert_eq!(version, self.1);
        }
        self.0.load(profile, slot)
    }
    fn insert(&self, _: ProfileId, _: KeySlot, _: &SecretKey) -> Result<(), SourceError> {
        panic!("verification cannot create slots")
    }
}

pub(super) fn verify(
    db: &Database,
    keys: &Keys,
    active: KeyVersion,
    tasks: &[(TaskId, KeyVersion)],
) {
    let (store, lock) = ito_sqlite::ProcessLock::open(&db.path(), None, ito_runtime::SystemClock)
        .expect("independent owner");
    assert_eq!(store.active_key(), Ok(Some(active)));
    let scope = store
        .authorize(PrincipalId::new(1).expect("owner"))
        .expect("grant");
    for &(task, version) in tasks {
        let batch = store
            .load_sources(scope, task)
            .expect("read")
            .expect("live");
        Vault::new(&Only(keys, version), scope.profile, active)
            .verify(&batch)
            .expect("original version");
    }
    store.close().expect("close");
    lock.cancel_startup().expect("return ownership");
}

#[test]
fn a_lost_rotation_reply_never_publishes_the_abandoned_slot_or_changes_the_receipt() {
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let keys = Arc::new(Uncertain::default());
    let opts = ProfileOptions::new(db.path(), root.path()).keys(keys.clone());
    let host = ManagedProfile::create(opts.clone()).expect("create");
    let first = host.rotate_key().expect("activate credentials");
    let app = client(&host);
    let input = with_tracker(&pieces::metadata(), "https://tracker.invalid/announce");
    let key = host_id();
    let original = app.add(key, &input, only(2).paused()).expect("first");
    keys.lose_reply.store(true, Ordering::Release);
    assert_eq!(
        host.rotate_key(),
        Err(ProfileError::Source(SourceError::KeyUnavailable))
    );
    let lost = keys
        .abandoned
        .lock()
        .expect("interrupted")
        .expect("inserted");
    assert_ne!(lost, first);
    assert_eq!(keys.keys.slots.lock().expect("keys").len(), 3);
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
    verify(&db, &keys.keys, first, &[(original.task, first)]);

    let host = ManagedProfile::open(opts.clone()).expect("reopen");
    let app = client(&host);
    let second = app
        .add(host_id(), &input, only(1).paused())
        .expect("still first version");
    let current = host.rotate_key().expect("next rotation");
    assert_ne!(current, lost);
    assert_ne!(current, first);
    let third = app
        .add(host_id(), &input, only(3).paused())
        .expect("current version");
    assert_eq!(app.add(key, &input, only(2).paused()), Ok(original));
    assert_eq!(db.totals(), Totals::created(3));
    assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
    verify(
        &db,
        &keys.keys,
        current,
        &[
            (original.task, first),
            (second.task, first),
            (third.task, current),
        ],
    );
    assert_eq!(keys.keys.slots.lock().expect("keys").len(), 4);

    // A lost stable slot cannot be replaced, even by an explicit rotation.
    keys.keys
        .slots
        .lock()
        .expect("keys")
        .remove(&(host.profile_id(), KeySlot::Replay))
        .expect("remove synthetic replay slot");
    let host = ManagedProfile::open(opts).expect("open without replay");
    let app = client(&host);
    assert_eq!(
        app.add(key, &input, only(2).paused()),
        Err(ProfileError::Source(SourceError::KeyUnavailable))
    );
    assert_eq!(
        host.rotate_key(),
        Err(ProfileError::Source(SourceError::KeyUnavailable))
    );
    assert_eq!(keys.keys.slots.lock().expect("keys").len(), 3);
    assert_eq!(db.totals(), Totals::created(3));
    assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
}

#[test]
fn missing_keys_never_authorize_replacing_an_existing_slot_or_omitting_sources() {
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let keys = Arc::new(Keys::default());
    let opts = ProfileOptions::new(db.path(), root.path()).keys(keys.clone());
    let profile = ManagedProfile::create(opts.clone()).expect("create");
    let app = client(&profile);
    let original = host_id();
    let input = with_tracker(&pieces::metadata(), "https://tracker.invalid/announce");
    let locked = ProfileError::Source(SourceError::KeyUnavailable);
    keys.locked.store(true, Ordering::Release);
    assert_eq!(
        app.add(original, &input, only(2).paused()),
        Err(locked.clone())
    );
    assert_eq!(profile.rotate_key(), Err(locked.clone()));
    assert!(keys.slots.lock().expect("keys").is_empty());
    assert_eq!(db.totals(), Totals::default());
    assert!(!root.path().join("test").exists());

    keys.locked.store(false, Ordering::Release);
    let row = app.add(original, &input, only(2).paused()).expect("unlock");
    let version = keys
        .slots
        .lock()
        .expect("keys")
        .keys()
        .find_map(|(_, slot)| match slot {
            KeySlot::Encryption(version) => Some(*version),
            KeySlot::Replay => None,
        })
        .expect("new key");
    assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
    verify(&db, &keys, version, &[(row.task, version)]);
    let slot = (profile.profile_id(), KeySlot::Encryption(version));
    let held = keys
        .slots
        .lock()
        .expect("keys")
        .remove(&slot)
        .expect("suspend");
    let profile = ManagedProfile::open(opts).expect("without encryption");
    let app = client(&profile);
    let next = host_id();
    assert_eq!(app.add(next, &input, only(1).paused()), Err(locked));
    assert_eq!(keys.slots.lock().expect("keys").len(), 1);
    assert_eq!(db.totals(), Totals::created(1));
    assert!(!root.path().join("test/a").exists());
    assert!(
        keys.slots
            .lock()
            .expect("keys")
            .insert(slot, held)
            .is_none()
    );
    let second = app.add(next, &input, only(1).paused()).expect("retry");
    assert_eq!(app.add(original, &input, only(2).paused()), Ok(row));
    assert_eq!(db.totals(), Totals::created(2));
    assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
    verify(
        &db,
        &keys,
        version,
        &[(row.task, version), (second.task, version)],
    );
}

#[test]
fn restoring_a_backup_older_than_the_first_slot_does_not_authorize_replacing_a_lost_replay_key() {
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let keys = Arc::new(Keys::default());
    let options = ProfileOptions::new(db.path(), root.path()).keys(keys.clone());
    let host = ManagedProfile::create(options.clone()).expect("create");
    let backup = db.path().with_extension("before-keys");
    host.backup(&backup).expect("backup before first rotation");
    let previous = host.rotate_key().expect("first version after backup");
    let replay = (host.profile_id(), KeySlot::Replay);
    let original = keys
        .slots
        .lock()
        .expect("keys")
        .remove(&replay)
        .expect("lost replay");
    assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
    let host = ManagedProfile::restore(options, &backup).expect("old inventory");
    assert_eq!(
        host.rotate_key(),
        Err(ProfileError::Source(SourceError::KeyUnavailable))
    );
    assert_eq!(keys.slots.lock().expect("keys").len(), 1);
    assert!(
        keys.slots
            .lock()
            .expect("keys")
            .insert(replay, original)
            .is_none()
    );
    let next = host.rotate_key().expect("real replay restored");
    assert_ne!(previous, next);
    assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
    verify(&db, &keys, next, &[]);
}
