//! The kill points separate the two SQLite commits, mark replacement,
//! truncation, publication and both syncs from the first registration.

use super::*;
use std::fs;

#[test]
fn a_failed_sync_during_open_cannot_leave_a_live_reservation() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    for point in ["record", "directory"] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("sync.db");
        killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
        FAIL_SYNC.set(Some(point));
        assert!(
            matches!(
                ProcessLock::open(&path, None, Fixed),
                Err(StoreError::Io(_))
            ),
            "{point}"
        );
        assert_eq!(FAIL_SYNC.get(), None);
        assert!(fs::read(path.with_extension("db.ito-life"))?.is_empty());
        let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
        assert!(!proof(&store, &lock)?);
        store.close()?;
        lock.cancel_startup()?;
    }
    Ok(())
}

#[test]
fn a_kill_between_any_two_open_writes_cannot_admit_an_excluded_execution() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    for point in [
        "activation",
        "restart",
        "mark",
        "truncate",
        "write",
        "sync",
        "directory",
    ] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("cut.db");
        killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
        let sidecar = path.with_extension("db.ito-life");
        let old = fs::read(&sidecar)?;
        let db = rusqlite::Connection::open(&path)?;
        // Keep a valid stamp for this very inode but break the mark pairing.
        db.execute("UPDATE process_lock SET mark=randomblob(16)", [])?;
        drop(db);
        killed(&path, &format!("cut-{point}"), || Ok(()))?;
        let after = fs::read(&sidecar)?;
        match point {
            "activation" | "restart" | "mark" => assert_eq!(after, old),
            "truncate" => assert!(after.is_empty()),
            _ => assert!(!after.is_empty() && after != old),
        }
        for _ in 0..2 {
            let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
            assert!(!proof(&store, &lock)?, "extra coverage at {point}");
            store.close()?;
            lock.cancel_startup()?;
        }
    }
    Ok(())
}

#[test]
fn a_torn_owner_write_loses_coverage_even_with_the_original_mark_and_inode() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("torn.db");
    killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
    let sidecar = path.with_extension("db.ito-life");
    let mut record = fs::read(&sidecar)?;
    let last = record.last_mut().expect("digest");
    *last ^= 1;
    fs::write(&sidecar, record)?;
    let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
    assert!(!proof(&store, &lock)?);
    store.close()?;
    lock.cancel_startup()
}
