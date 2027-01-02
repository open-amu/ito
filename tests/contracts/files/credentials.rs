//! Only the platform key store is simulated. Exercise the production vault
//! through managed file admission, independent SQLite reads and cold replay.

#[path = "credentials/metadata.rs"]
mod metadata;

use super::*;
use ito_credentials::{KeySlot, KeyStore, KeyVersion, SecretKey, Vault};
use ito_ports::{
    sources::{SealedEntry, SealedSources, SourceError, SourceKind, SourceList, SourceStore},
    store::ProfileId,
};
use ito_runtime::SourceAdmissionError;
use std::collections::{HashMap, hash_map::Entry};

#[derive(Default)]
struct MemoryKeys(Mutex<HashMap<(ProfileId, KeySlot), SecretKey>>);

impl MemoryKeys {
    fn take(&self, profile: ProfileId, slot: KeySlot) -> SecretKey {
        self.0
            .lock()
            .expect("keys")
            .remove(&(profile, slot))
            .expect("provisioned slot")
    }
}

impl KeyStore for MemoryKeys {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        self.0
            .lock()
            .expect("keys")
            .get(&(profile, slot))
            .map(|key| SecretKey::new(*key.as_bytes()))
            .ok_or(SourceError::KeyUnavailable)
    }

    fn insert(
        &self,
        profile: ProfileId,
        slot: KeySlot,
        key: &SecretKey,
    ) -> Result<(), SourceError> {
        let mut keys = self.0.lock().expect("keys");
        let Entry::Vacant(entry) = keys.entry((profile, slot)) else {
            return Err(SourceError::ProtectionFailed);
        };
        entry.insert(SecretKey::new(*key.as_bytes()));
        Ok(())
    }
}

const SECRET: &str = "synthetic-station-passkey";
const UNAVAILABLE: SourceAdmissionError =
    SourceAdmissionError::Sources(SourceError::KeyUnavailable);

fn trackers(passkey: &str) -> SourceList {
    let mut list = SourceList::new();
    for site in ["first-private-site", "second-private-site"] {
        let url = format!("https://{site}.invalid/announce?passkey={passkey}");
        list.push(SourceKind::Tracker, 0, &url).expect("endpoint");
    }
    list
}

fn load(host: &Host, client: Client, receipt: Receipt) -> SealedSources {
    host.store
        .load_sources(client.scope, receipt.task)
        .expect("read")
        .expect("live sources")
}

fn key_version(number: u64) -> KeyVersion {
    KeyVersion::new(number).expect("key version")
}

fn redacted(data: &[u8], keys: &MemoryKeys) {
    for marker in [SECRET, "first-private-site", "second-private-site"] {
        assert!(
            !data
                .windows(marker.len())
                .any(|part| part == marker.as_bytes())
        );
    }
    for key in keys.0.lock().expect("keys").values() {
        assert!(!data.windows(32).any(|part| part == key.as_bytes()));
    }
}

#[test]
fn the_live_journal_and_cold_database_keep_only_sealed_sources() {
    let (db, host, client, _dir, root) = setup();
    let keys = MemoryKeys::default();
    let vault = Vault::new(&keys, client.scope.profile, key_version(1));
    vault.provision().expect("fresh profile");
    let list = trackers(SECRET);
    let request = client.create(1, 2, 3);
    let receipt = host
        .files(&root)
        .sources(&vault)
        .create(request.clone(), &targets(), &list)
        .expect("create");
    let stored = load(&host, client, receipt);
    vault.verify(&stored).expect("live verification");
    let snapshot = host.snapshot(client.scope, receipt.task);
    let diagnostic = format!(
        "{request:?} {receipt:?} {list:?} {stored:?} {:?} {snapshot:?}",
        stored.entries()
    );
    redacted(diagnostic.as_bytes(), &keys);
    let wal = fs::read(db.path().with_extension("db-wal")).expect("WAL");
    assert!(!wal.is_empty());
    redacted(&wal, &keys);
    host.close();

    redacted(&fs::read(db.path()).expect("closed database"), &keys);
    // The WAL may still own committed pages. Check logical BLOBs through
    // an independent connection without requiring a checkpoint on close.
    for (ordinal, row) in (1u16..).zip(stored.entries()) {
        let bytes: Vec<u8> = db
            .reader()
            .query_row(
                "SELECT ciphertext FROM network_sources WHERE task_id=?1 AND ordinal=?2",
                (receipt.task.get(), ordinal),
                |record| record.get(0),
            )
            .expect("committed envelope");
        assert!(row.ciphertext() == bytes);
    }
    let cold = db.reopen();
    let reopened = Vault::new(&keys, client.scope.profile, key_version(1));
    let loaded = load(&cold, client, receipt);
    assert_eq!(loaded, stored);
    reopened.verify(&loaded).expect("cold verification");
    assert_eq!(
        cold.files(&root)
            .sources(&reopened)
            .create(request, &targets(), &list),
        Ok(receipt)
    );
    assert_eq!(db.totals(), Totals::created(1));
}

#[test]
fn rotation_preserves_active_reads_and_only_the_replay_key_is_required_after_release() {
    let (db, host, client, _dir, root) = setup();
    let keys = MemoryKeys::default();
    let profile = client.scope.profile;
    let vault = Vault::new(&keys, profile, key_version(1));
    vault.provision().expect("fresh profile");
    let input = trackers(SECRET);
    let request = client.create(1, 2, 3);
    let first = host
        .files(&root)
        .sources(&vault)
        .create(request.clone(), &targets(), &input)
        .expect("first");
    let original = load(&host, client, first);
    host.close();

    let host = db.reopen();
    let current = Vault::new(&keys, profile, key_version(2));
    current.rotate().expect("new encryption key");
    let files = host.files(&root);
    let submit = |list: &SourceList| {
        files
            .sources(&current)
            .create(request.clone(), &targets(), list)
    };
    current
        .verify(&load(&host, client, first))
        .expect("historical key");
    assert_eq!(submit(&input), Ok(first));
    assert_eq!(load(&host, client, first), original);
    let second = files
        .sources(&current)
        .create(client.create(3, 2, 4), &targets(), &input)
        .expect("second");
    let sibling = load(&host, client, second);
    drop(keys.take(profile, KeySlot::Encryption(key_version(1))));
    assert_eq!(current.verify(&original), Err(SourceError::KeyUnavailable));
    assert_eq!(current.verify(&sibling), Ok(()));
    assert_eq!(submit(&input), Ok(first));
    assert_eq!(db.totals(), Totals::created(2));
    remove(&host, client, first);
    assert_eq!(files.release(first.task), Ok(true));
    assert_eq!(host.store.load_sources(client.scope, first.task), Ok(None));
    let remaining: usize = db
        .reader()
        .query_row(
            "SELECT count(ciphertext) FROM network_sources WHERE task_id=?1",
            [first.task.get()],
            |row| row.get(0),
        )
        .expect("retired");
    assert_eq!(remaining, 0);
    let totals = db.totals();
    // Even the latest encryption key can go offline. A receipt cannot
    // depend on opening or re-sealing the retired attachment.
    drop(keys.take(profile, KeySlot::Encryption(key_version(2))));
    assert_eq!(submit(&input), Ok(first));
    assert_eq!(
        submit(&trackers("changed")),
        Err(SourceAdmissionError::Service(ServiceError::Storage(
            StoreFailure::RequestConflict
        )))
    );
    let replay = keys.take(profile, KeySlot::Replay);
    assert_eq!(submit(&input), Err(UNAVAILABLE));
    keys.insert(profile, KeySlot::Replay, &replay)
        .expect("unlock");
    assert_eq!(submit(&input), Ok(first));
    assert_eq!(load(&host, client, second), sibling);
    assert_eq!(db.totals(), totals);
    assert_eq!(host.scheduler.usage(), Ok(Default::default()));
}

#[test]
fn active_rows_require_their_original_task_position_profile_and_key_material() {
    let (db, host, client, _dir, root) = setup();
    let keys = MemoryKeys::default();
    let profile = client.scope.profile;
    let vault = Vault::new(&keys, profile, key_version(1));
    vault.provision().expect("fresh profile");
    let files = host.files(&root);
    let create = |request| {
        files
            .sources(&vault)
            .create(request, &targets(), &trackers(SECRET))
            .expect("admission")
    };
    let first = create(client.create(1, 2, 3));
    let second = create(client.create(2, 2, 4));
    let left = load(&host, client, first);
    let right = load(&host, client, second);
    assert!(left.tag() != right.tag());
    assert_eq!(vault.verify(&left), Ok(()));
    assert_eq!(vault.verify(&right), Ok(()));
    // Both senders have identical cleartext, role and tier. Neither the
    // reader nor the row shape distinguishes the misplaced ciphertext.
    for replacement in [&left.entries()[1], &right.entries()[0]] {
        let entries = [replacement, &left.entries()[1]]
            .into_iter()
            .map(|row| {
                SealedEntry::new(row.kind(), row.tier(), row.ciphertext().to_vec())
                    .expect("valid shape")
            })
            .collect();
        let misplaced = SealedSources::new(left.binding(), *left.tag(), entries).expect("shape");
        assert_eq!(vault.verify(&misplaced), Err(SourceError::ProtectionFailed));
    }
    let other_profile = ProfileId::new(42).expect("other profile");
    assert_ne!(profile, other_profile);
    let foreign = Vault::new(&keys, other_profile, key_version(1));
    foreign.provision().expect("second profile");
    assert_eq!(foreign.verify(&left), Err(SourceError::ProtectionFailed));
    let slot = KeySlot::Encryption(key_version(1));
    let original = keys.take(profile, slot);
    let other = keys.take(other_profile, slot);
    keys.insert(profile, slot, &other).expect("misplaced key");
    assert_eq!(vault.verify(&left), Err(SourceError::ProtectionFailed));
    drop(keys.take(profile, slot));
    keys.insert(profile, slot, &original).expect("correct key");
    assert_eq!(vault.verify(&load(&host, client, first)), Ok(()));
    assert_eq!(load(&host, client, second), right);
    assert_eq!(db.totals(), Totals::created(2));
}

#[test]
fn a_missing_key_blocks_create_before_directory_allocation_or_receipt_publication() {
    let (db, host, client, dir, root) = setup();
    let keys = MemoryKeys::default();
    let profile = client.scope.profile;
    let vault = Vault::new(&keys, profile, key_version(1));
    vault.provision().expect("fresh profile");
    let request = client.create(1, 2, 3);
    let submit = || {
        host.files(&root)
            .sources(&vault)
            .create(request.clone(), &targets(), &trackers(SECRET))
    };
    let directories = || fs::read_dir(dir.path()).expect("registered root").count();
    let before = directories();
    for slot in [KeySlot::Replay, KeySlot::Encryption(key_version(1))] {
        let key = keys.take(profile, slot);
        let failure = submit().expect_err("key required");
        assert_eq!(failure, UNAVAILABLE);
        redacted(format!("{failure:?}").as_bytes(), &keys);
        assert_eq!(directories(), before);
        assert_eq!(db.totals(), Totals::default());
        assert_eq!(counts(&db), (0, 0, 0));
        assert_eq!(host.scheduler.usage(), Ok(Default::default()));
        assert_eq!(
            host.service.receipt(client.scope, request.command.id()),
            Ok(None)
        );
        keys.insert(profile, slot, &key)
            .expect("no implicit replacement");
    }
    let receipt = submit().expect("unlocked");
    assert_eq!(vault.verify(&load(&host, client, receipt)), Ok(()));
    assert_eq!(db.totals(), Totals::created(1));
}
