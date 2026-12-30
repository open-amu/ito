//! Force the window between fork and exec by keeping a duplicate of the
//! same open description until the next owner has taken the lock.

use super::*;
use crate::process_lock::tests::finish;
use std::fs;

fn duplicate(lock: &ProcessLock) -> Result<File> {
    lock.with_owner(|owner| Ok(owner.file.descriptor()?.try_clone()?))
}

fn excluded(path: &Path) -> Result<()> {
    let file = File::open(path.with_extension("db.ito-life"))?;
    assert!(matches!(file.try_lock(), Err(TryLockError::WouldBlock)));
    Ok(())
}

#[test]
fn a_child_started_during_recovery_does_not_delay_the_second_open() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("open.db");
    killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
    let sidecar = path.with_extension("db.ito-life");
    let saved = fs::read(&sidecar)?;
    assert!(!saved.is_empty());
    killed(&path, "cut-before-write", || Ok(()))?;
    assert_eq!(fs::read(&sidecar)?, saved);
    let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
    assert!(proof(&store, &lock)?);
    store.close()?;
    let inherited = duplicate(&lock)?;
    excluded(&path)?;
    unix::while_inherited(inherited, || {
        excluded(&path)?;
        lock.cancel_startup()?;
        let released = fs::read(&sidecar)?;
        assert_ne!(released, saved);
        // Exactly the second recovery in the interrupted handoff.
        recovered(&path)?;
        assert_eq!(fs::read(&sidecar)?, released);
        Ok(())
    })
}

#[test]
fn an_ordinary_open_after_certified_close_does_not_wait_for_the_child() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("close.db");
    let (store, lock) = ProcessLock::create(&path, Fixed)?;
    let history = store.history();
    let inherited = duplicate(&lock)?;
    finish(&store);
    excluded(&path)?;
    lock.close()?;
    let ordinary = SqliteStore::open(&path, None, Fixed)?;
    assert!(ordinary.previously_clean());
    assert_eq!(ordinary.history(), history);
    drop(inherited);
    assert!(matches!(
        ProcessLock::open(&path, None, Fixed),
        Err(StoreError::Busy)
    ));
    ordinary.close()
}

#[test]
fn an_unused_reservation_only_holds_the_file_for_its_own_scope() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("unused.db");
    let (store, lock) = ProcessLock::create(&path, Fixed)?;
    store.close()?;
    lock.cancel_startup()?;
    let pending = reserve(&path, false)?.expect("ordinary open");
    let inherited = pending.descriptor()?.try_clone()?;
    excluded(&path)?;
    drop(pending);
    let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
    drop(inherited);
    excluded(&path)?;
    store.close()?;
    lock.cancel_startup()
}

#[test]
fn releasing_the_last_check_allows_handoff_but_a_failed_sync_does_not() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    for fail in [false, true] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("check.db");
        let (store, lock) = ProcessLock::create(&path, Fixed)?;
        let check = lock.with_owner(|owner| Ok(Arc::clone(&owner.file)))?;
        let inherited = duplicate(&lock)?;
        store.close()?;
        if fail {
            FAIL_SYNC.set(Some("record"));
            assert!(matches!(lock.cancel_startup(), Err(StoreError::Io(_))));
            assert_eq!(FAIL_SYNC.get(), None);
        } else {
            lock.cancel_startup()?;
        }
        excluded(&path)?;
        drop(check);
        if fail {
            excluded(&path)?;
        } else {
            let (next, guard) = ProcessLock::open(&path, None, Fixed)?;
            next.close()?;
            guard.cancel_startup()?;
        }
        drop(inherited);
    }
    Ok(())
}
