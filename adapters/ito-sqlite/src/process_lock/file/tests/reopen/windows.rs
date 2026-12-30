//! A second open can inspect identity but cannot access the locked bytes.

use super::*;
use sha2::{Digest, Sha256};
use std::{fs, os::windows::fs::FileExt};

#[test]
fn the_pins_protect_both_names_and_a_changed_record_revokes_proof() -> Result<()> {
    assert!(
        ProcessLock::is_supported(),
        "the Windows handoff suite requires exit proof"
    );
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("live.db");
    let name = path.with_extension("db.ito-life");
    killed(&path, "", || Ok(()))?;
    let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
    let before = crate::open::Directory::walks();
    for _ in 0..8 {
        lock.check()?;
    }
    assert_eq!(crate::open::Directory::walks(), before, "already pinned");
    assert!(proof(&store, &lock)?);
    assert!(
        crate::open::Directory::walks() > before,
        "fresh proof probe"
    );
    for pinned in [&path, &name] {
        let error = fs::rename(pinned, dir.path().join("old")).expect_err("pinned name");
        assert_eq!(error.raw_os_error(), Some(32));
    }
    assert_eq!(
        fs::read(&name).expect_err("locked").raw_os_error(),
        Some(33)
    );

    let reservation = lock
        .held
        .lock()
        .expect("owner")
        .as_ref()
        .expect("held")
        .file
        .clone();
    let file = reservation.descriptor()?;
    let mut bytes = [0; 100];
    assert_eq!(file.seek_read(&mut bytes, 0)?, bytes.len());
    let owner = ito_process_sys::ProcessIdentity::current().expect("process");
    assert_eq!(&bytes[56..60], &owner.pid.to_be_bytes());
    assert_eq!(&bytes[60..68], &owner.start.to_be_bytes());
    checksum(&bytes);
    assert_eq!(file.seek_write(&[bytes[0] ^ 1], 0)?, 1);
    file.sync_all()?;
    assert!(lock.check().is_err());
    assert!(!proof(&store, &lock)?);
    assert_eq!(file.seek_write(&bytes[..1], 0)?, 1);
    file.sync_all()?;
    drop(reservation);
    store.close()?;
    lock.cancel_startup()?;
    let released = fs::read(name)?;
    assert_eq!(&released[..56], &bytes[..56]);
    assert_eq!(&released[56..68], &[0; 12]);
    checksum(&released);
    Ok(())
}

fn checksum(bytes: &[u8]) {
    let digest = Sha256::new()
        .chain_update(b"ito-process-lock-windows-v1")
        .chain_update(&bytes[..68])
        .finalize();
    assert_eq!(&bytes[68..], &digest[..]);
}

#[test]
fn an_execution_excluded_by_an_ordinary_open_never_walks_the_directory() -> Result<()> {
    use crate::open::Directory;

    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("excluded.db");
    killed(&path, "", || Ok(()))?;
    let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
    let before = Directory::walks();
    assert!(proof(&store, &lock)?);
    assert!(
        Directory::walks() > before,
        "eligible proof must check the lock"
    );
    store.close()?;
    lock.cancel_startup()?;

    // An unmanaged opener breaks coverage for this same unsettled writer.
    SqliteStore::open(&path, None, Fixed)?.close()?;
    let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
    let before = Directory::walks();
    for _ in 0..8 {
        assert!(!proof(&store, &lock)?);
    }
    assert_eq!(Directory::walks(), before);
    store.close()?;
    lock.cancel_startup()
}

#[test]
fn cancellation_and_clean_shutdown_release_without_another_directory_walk() -> Result<()> {
    use crate::open::Directory;

    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("release.db");
    let (store, lock) = ProcessLock::create(&path, Fixed)?;
    store.close()?;
    let before = Directory::walks();
    lock.cancel_startup()?;
    let cancelled = Directory::walks() - before;

    let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
    crate::process_lock::tests::finish(&store);
    let before = Directory::walks();
    lock.close()?;
    assert_eq!((cancelled, Directory::walks() - before), (0, 0));
    Ok(())
}

#[test]
fn a_failed_directory_flush_still_fails_release() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("flush.db");
    let (store, lock) = ProcessLock::create(&path, Fixed)?;
    store.close()?;
    FAIL_SYNC.set(Some("directory"));
    assert!(matches!(lock.cancel_startup(), Err(StoreError::Io(_))));
    assert_eq!(FAIL_SYNC.get(), None);
    let bytes = fs::read(path.with_extension("db.ito-life"))?;
    assert_eq!(&bytes[56..68], &[0; 12]);
    checksum(&bytes);
    Ok(())
}
