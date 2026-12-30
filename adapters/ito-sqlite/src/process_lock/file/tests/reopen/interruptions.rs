//! The kill points separate the two SQLite commits, mark replacement,
//! record preparation, publication and both syncs from the first registration.

use super::*;
use std::fs;

#[test]
fn a_kill_before_replacing_the_owner_keeps_the_previous_exit_proof() -> Result<()> {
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
    assert_eq!(fs::read(sidecar)?, saved);
    recovered(&path)?;
    recovered(&path)
}

#[test]
fn a_kill_before_cancelling_startup_keeps_the_current_owner_and_exit_proof() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("cancel.db");
    killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
    let sidecar = path.with_extension("db.ito-life");
    killed(&path, "cut-before-release", || {
        let file = File::open(&sidecar)?;
        #[cfg(windows)]
        {
            // Only the owner can read those bytes until termination.
            assert_eq!(
                fs::read(&sidecar).expect_err("locked").raw_os_error(),
                Some(33)
            );
            assert!(matches!(file.try_lock(), Err(TryLockError::WouldBlock)));
        }
        #[cfg(unix)]
        assert!(matches!(
            record::Record::previous(&file),
            Err(StoreError::Busy)
        ));
        Ok(())
    })?;
    recovered(&path)?;
    recovered(&path)
}

#[test]
fn a_wrong_length_record_is_cleared_and_repaired_without_exit_proof() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    for longer in [false, true] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("size.db");
        killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
        let sidecar = path.with_extension("db.ito-life");
        let file = File::options().write(true).open(&sidecar)?;
        let size = file.metadata()?.len();
        file.set_len(if longer { size + 1 } else { size - 1 })?;
        drop(file);
        killed(&path, "cut-before-write", || Ok(()))?;
        assert!(fs::read(&sidecar)?.is_empty());
        let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
        assert!(!proof(&store, &lock)?);
        store.close()?;
        lock.cancel_startup()?;
        assert_eq!(sidecar.metadata()?.len(), size);
        assert!(record::Record::read(&File::open(sidecar)?)?.is_some());
    }
    Ok(())
}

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
        "before-write",
        "partial",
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
            "activation" | "restart" | "mark" | "before-write" => assert_eq!(after, old),
            "partial" => {
                assert_eq!(after.len(), old.len());
                assert_ne!(after, old);
                assert!(record::Record::read(&File::open(&sidecar)?)?.is_none());
            }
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
