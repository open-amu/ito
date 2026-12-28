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
