//! Reservations belong to a particular profile and history, including after a crash.

use crate::{Result, SqliteStore, StoreError};
use ito_ports::{clock::Clock, store::StoreFailure};

mod cuts;
mod damage;

#[test]
fn clearing_an_edited_only_source_cannot_recreate_the_replay_key() -> Result<()> {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE store_meta(singleton,store_epoch);
         INSERT INTO store_meta VALUES(1,1);
         CREATE TABLE store_epochs(store_epoch,reason);
         INSERT INTO store_epochs VALUES(1,'created');
         CREATE TABLE network_source_sets(task_id);
         CREATE TABLE network_sources(task_id);
         CREATE TABLE metadata_source_sets(task_id);
         CREATE TABLE metadata_sources(task_id);
         CREATE TABLE tracker_sources(task_id);
         CREATE TABLE task_edits(task_id,kind,operand);",
    )?;
    assert!(super::empty_origin(&db)?);
    db.execute("INSERT INTO tracker_sources VALUES (1)", [])?;
    assert!(matches!(super::empty_origin(&db), Err(StoreError::Corrupt)));
    db.execute("DELETE FROM tracker_sources", [])?;
    db.execute_batch(
        "INSERT INTO task_edits VALUES(1,'trackers',CAST(X'0001' || zeroblob(32) AS BLOB));
         INSERT INTO task_edits VALUES(1,'trackers',zeroblob(34));",
    )?;
    assert!(!super::empty_origin(&db)?);
    Ok(())
}

struct Time;

impl Clock for Time {
    fn now(&self) -> u64 {
        1_767_225_600
    }
}

#[test]
fn publication_needs_the_latest_reservation_and_repeat_cannot_cancel_its_successor() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let store = SqliteStore::create(&path, Time)?;
    assert_eq!(store.active_key(), Ok(None));
    let old = store.reserve_key().expect("pending");
    assert!(old.can_provision());
    let first = store.reserve_key().expect("replacement");
    assert!(first.can_provision());
    assert_ne!(old.key_version(), first.key_version());
    assert_eq!(store.publish_key(old), Err(StoreFailure::StalePlan));
    assert_eq!(store.active_key(), Ok(None));
    assert_eq!(store.publish_key(first), Ok(()));
    let next = store.reserve_key().expect("rotation");
    assert!(!next.can_provision());
    assert_ne!(first.key_version(), next.key_version());
    assert_eq!(store.publish_key(first), Ok(()));
    assert_eq!(store.active_key(), Ok(Some(first.key_version())));
    assert_eq!(store.publish_key(next), Ok(()));
    assert_eq!(store.publish_key(first), Err(StoreFailure::StalePlan));
    store.close()?;
    assert_eq!(store.active_key(), Err(StoreFailure::Closed));
    assert!(matches!(store.reserve_key(), Err(StoreFailure::Closed)));
    assert_eq!(store.publish_key(next), Err(StoreFailure::Closed));
    let store = SqliteStore::open(&path, None, Time)?;
    assert_eq!(store.active_key(), Ok(Some(next.key_version())));
    assert_eq!(store.publish_key(next), Ok(()));
    store.close()
}

#[test]
fn concurrent_reservations_share_one_slot_and_only_its_owner_can_publish() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let store = SqliteStore::create(&path, Time)?;
    let gate = std::sync::Barrier::new(8);
    let pending = std::thread::scope(|scope| {
        let jobs = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    gate.wait();
                    store.reserve_key().expect("reservation")
                })
            })
            .collect::<Vec<_>>();
        jobs.into_iter()
            .map(|job| job.join().expect("published reply"))
            .collect::<Vec<_>>()
    });
    assert_eq!(store.active_key(), Ok(None));
    let owner = store.read(|db| {
        Ok(db.query_row(
            "SELECT pending_version FROM source_keys WHERE (SELECT count(*) FROM source_keys)=1",
            [],
            |row| row.get::<_, u64>(0),
        )?)
    })?;
    store.close()?;
    let store = SqliteStore::open(&path, None, Time)?;
    let mut accepted = 0;
    for slot in pending {
        assert!(slot.can_provision());
        assert!(i64::try_from(slot.key_version().get()).is_ok());
        if slot.key_version().get() == owner {
            assert_eq!(store.publish_key(slot), Ok(()));
            accepted += 1;
        } else {
            assert_eq!(store.publish_key(slot), Err(StoreFailure::StalePlan));
        }
    }
    assert_eq!(accepted, 1);
    let active = store.active_key().expect("active").expect("published");
    assert_eq!(active.get(), owner);
    store.close()
}

#[test]
fn a_backup_older_than_the_first_publication_cannot_authorize_a_new_replay_key() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let copy = dir.path().join("copy.db");
    let store = SqliteStore::create(&path, Time)?;
    store.backup(&copy)?;
    let first = store.reserve_key().expect("first");
    assert!(first.can_provision());
    assert_eq!(store.publish_key(first), Ok(()));
    store.close()?;
    let restored = SqliteStore::restore(&path, &copy, None, Time)?;
    assert_eq!(restored.active_key(), Ok(None));
    assert_eq!(restored.publish_key(first), Err(StoreFailure::WrongEpoch));
    let pending = restored.reserve_key().expect("restored");
    assert!(!pending.can_provision());
    restored.close()?;
    let reopened = SqliteStore::open(&path, None, Time)?;
    let next = reopened.reserve_key().expect("existing replay key");
    assert!(!next.can_provision());
    assert_eq!(reopened.publish_key(pending), Err(StoreFailure::StalePlan));
    assert_eq!(reopened.publish_key(next), Ok(()));
    assert_eq!(reopened.active_key(), Ok(Some(next.key_version())));
    reopened.close()
}

#[test]
fn a_backup_preserves_the_published_version_and_cannot_complete_a_pending_rotation() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let copy = dir.path().join("copy.db");
    let store = SqliteStore::create(&path, Time)?;
    let other = SqliteStore::create(&dir.path().join("other.db"), Time)?;
    let first = store.reserve_key().expect("first");
    assert_eq!(other.publish_key(first), Err(StoreFailure::Unauthorized));
    assert_eq!(other.active_key(), Ok(None));
    other.close()?;
    assert_eq!(store.publish_key(first), Ok(()));
    let old = store.reserve_key().expect("old");
    store.backup(&copy)?;
    assert_eq!(store.publish_key(old), Ok(()));
    store.close()?;
    let mut previous = old;
    for _ in 0..2 {
        let restored = SqliteStore::restore(&path, &copy, None, Time)?;
        assert_eq!(restored.active_key(), Ok(Some(first.key_version())));
        assert_eq!(restored.publish_key(first), Err(StoreFailure::WrongEpoch));
        assert_eq!(restored.publish_key(old), Err(StoreFailure::WrongEpoch));
        assert_eq!(
            restored.publish_key(previous),
            Err(StoreFailure::WrongEpoch)
        );
        assert!(restored.read(|db| {
            Ok(db
                .prepare("SELECT 1 FROM source_keys WHERE pending_version IS NULL")?
                .exists([])?)
        })?);
        let fork = restored.reserve_key().expect("new epoch");
        assert!(!fork.can_provision());
        assert_ne!(fork.key_version(), old.key_version());
        assert_ne!(fork.key_version(), previous.key_version());
        assert_eq!(restored.publish_key(fork), Ok(()));
        previous = fork;
        restored.close()?;
        let reopened = SqliteStore::open(&path, None, Time)?;
        assert_eq!(reopened.active_key(), Ok(Some(fork.key_version())));
        reopened.close()?;
    }
    Ok(())
}
