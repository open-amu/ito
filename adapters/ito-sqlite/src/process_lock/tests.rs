//! Certified shutdown and backend retirement are independent. Neither
//! grants a survey of the current process on a subsequent open.

use super::*;
use ito_domain::{InstanceEpoch, InstanceId};
use ito_ports::shutdown::ShutdownStore;
use std::time::Duration;

pub(super) struct Fixed;
impl Clock for Fixed {
    fn now(&self) -> u64 {
        1_800_000_000
    }
}

fn session(number: u64) -> Session {
    Session {
        instance: InstanceId::new(number).expect("instance"),
        epoch: InstanceEpoch::new(1).expect("first session"),
    }
}

pub(super) fn finish(store: &SqliteStore) {
    assert_eq!(
        store.finish_shutdown(store.history(), Duration::from_secs(10)),
        Ok(true)
    );
}

#[test]
fn only_clean_shutdown_and_returning_every_registration_allow_reopening() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("host.db");
    let (store, lock) = ProcessLock::create(&path, Fixed)?;
    let history = store.history();
    assert!(matches!(lock.cancel_startup(), Err(StoreError::Busy)));
    for number in 1..=8 {
        lock.register(session(number))?;
    }
    assert!(matches!(lock.register(session(9)), Err(StoreError::Busy)));
    assert!(matches!(lock.close(), Err(StoreError::Busy)));
    for number in 1..8 {
        lock.retire(session(number))?;
    }
    assert!(matches!(lock.register(session(8)), Err(StoreError::Busy)));
    assert!(matches!(
        lock.retire(session(1)),
        Err(StoreError::UnmatchedBinding)
    ));
    finish(&store);
    assert!(matches!(lock.register(session(9)), Err(StoreError::Closed)));
    assert!(matches!(lock.close(), Err(StoreError::Busy)));
    assert!(matches!(
        ProcessLock::open(&path, None, Fixed),
        Err(StoreError::Busy)
    ));
    assert!(matches!(
        SqliteStore::open(&path, None, Fixed),
        Err(StoreError::Busy)
    ));
    lock.retire(session(8))?;
    assert!(matches!(lock.cancel_startup(), Err(StoreError::Busy)));
    lock.close()?;
    lock.close()?;
    assert!(matches!(lock.register(session(1)), Err(StoreError::Closed)));
    let (next, guard) = ProcessLock::open(&path, Some(history.profile), Fixed)?;
    assert!(next.previously_clean());
    assert_eq!(next.history(), history);
    assert!(matches!(guard.close(), Err(StoreError::Busy)));
    finish(&next);
    guard.close()
}

#[test]
fn returning_an_old_epoch_twice_never_reclaims_the_replacement_or_a_ninth_place() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("capacity.db");
    let (store, lock) = ProcessLock::create(&path, Fixed)?;
    let limit = u64::from(Session::MAX_DOWNLOADS.get());
    assert_eq!(limit, 8);
    for number in 1..=limit {
        lock.register(session(number))?;
    }
    let old = session(1);
    let next = Session {
        epoch: InstanceEpoch::new(2).expect("next session"),
        ..old
    };
    assert!(matches!(lock.register(next), Err(StoreError::Busy)));
    lock.retire(old)?;
    lock.register(next)?;
    for _ in 0..2 {
        assert!(matches!(
            lock.retire(old),
            Err(StoreError::UnmatchedBinding)
        ));
        assert!(matches!(
            lock.register(session(limit + 1)),
            Err(StoreError::Busy)
        ));
    }
    for number in 2..=limit {
        lock.retire(session(number))?;
    }
    finish(&store);
    assert!(matches!(lock.close(), Err(StoreError::Busy)));
    assert!(matches!(lock.cancel_startup(), Err(StoreError::Busy)));
    lock.retire(next)?;
    lock.close()?;
    let (reopened, owner) = ProcessLock::open(&path, None, Fixed)?;
    assert!(reopened.previously_clean());
    assert_eq!(reopened.history(), store.history());
    finish(&reopened);
    owner.close()
}

#[test]
fn an_inherited_owner_value_cannot_register_or_close_for_the_parent() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("host.db");
    let (store, mut lock) = ProcessLock::create(&path, Fixed)?;
    lock.owner_pid = 0;
    assert!(matches!(
        lock.register(session(1)),
        Err(StoreError::Unauthorized)
    ));
    finish(&store);
    assert!(matches!(lock.close(), Err(StoreError::Unauthorized)));
    assert!(matches!(
        ProcessLock::open(&path, None, Fixed),
        Err(StoreError::Busy)
    ));
    lock.owner_pid = process::id();
    lock.close()
}

#[test]
fn a_cancelled_startup_never_fabricates_a_clean_close() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("cancel.db");
    let (store, lock) = ProcessLock::create(&path, Fixed)?;
    let profile = store.history().profile;
    lock.check()?;
    store.close()?;
    assert!(matches!(lock.close(), Err(StoreError::Busy)));
    lock.cancel_startup()?;
    assert!(matches!(lock.check(), Err(StoreError::Closed)));
    let (next, guard) = ProcessLock::open(&path, Some(profile), Fixed)?;
    assert!(!next.previously_clean());
    finish(&next);
    guard.close()
}

#[test]
fn abandonment_keeps_the_descriptor_but_releases_the_record_after_the_last_check() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("abandon.db");
    let (store, lock) = ProcessLock::create(&path, Fixed)?;
    let checking = lock.with_owner(|owner| Ok(Arc::clone(&owner.file)))?;
    let record = Arc::downgrade(&checking);
    store.close()?;
    drop(lock);
    checking.check()?;
    drop(checking);
    assert!(
        record.upgrade().is_none(),
        "abandoned lock kept its heap record"
    );
    assert!(matches!(
        ProcessLock::open(&path, None, Fixed),
        Err(StoreError::Busy)
    ));
    Ok(())
}

#[test]
fn a_restore_inventory_requires_the_clean_displaced_database_and_ends_on_close() -> Result<()> {
    for mode in ["clean", "dirty", "missing", "ordinary", "replaced"] {
        let directory = crate::fixture::tempdir()?;
        let path = directory.path().join("tasks.db");
        let backup = directory.path().join("backup.db");
        let (store, lock) = ProcessLock::create(&path, Fixed)?;
        let previous = store.history();
        let marked = store.read(|db| {
            Ok(db.query_row(
                "SELECT mark IS NOT NULL FROM process_lock WHERE singleton=1",
                [],
                |r| r.get::<_, bool>(0),
            )?)
        })?;
        store.backup(&backup)?;
        if mode == "dirty" {
            store.close()?;
            lock.cancel_startup()?;
        } else {
            finish(&store);
            lock.close()?;
        }
        let path = if mode == "missing" {
            directory.path().join("new.db")
        } else {
            path
        };
        match mode {
            "ordinary" => SqliteStore::open(&path, None, Fixed)?.close()?,
            "replaced" => {
                let life = path.with_extension("db.ito-life");
                let saved = path.with_extension("old");
                std::fs::rename(&life, &saved)?;
                std::fs::copy(&saved, &life)?;
            }
            _ => {}
        }
        let (store, lock) = ProcessLock::restore(&path, &backup, Some(previous.profile), Fixed)?;
        let current = store.history();
        assert_ne!(current, previous);
        assert!(matches!(
            lock.restore_inventory(previous),
            Err(StoreError::WrongEpoch)
        ));
        let found = lock.restore_inventory(current)?;
        assert_eq!(found.is_some(), mode == "clean" && marked, "{mode}");
        if let Some(found) = found {
            assert_eq!(found.previous, previous);
            assert!(found.sessions.is_empty() && found.containers.is_empty());
            assert_eq!(
                found.nonce,
                lock.restore_inventory(current)?.expect("same open").nonce
            );
        }
        store.close()?;
        lock.cancel_startup()?;
        let (store, lock) = ProcessLock::open(&path, Some(previous.profile), Fixed)?;
        assert_eq!(store.history(), current);
        assert!(lock.restore_inventory(current)?.is_none());
        store.close()?;
        lock.cancel_startup()?;
    }
    Ok(())
}
