//! Run mobile admission on real Unix paths before any database, sidecar,
//! backup or displaced copy can appear in an untrusted directory.

use super::local_path;
use crate::{Result, SqliteStore, StoreError};
use ito_ports::clock::Clock;
use std::{
    fs::{self, Permissions},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

// The synchronous storage entry runs in the calling test thread. Leave
// unrelated Unix callers under their normal desktop policy.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
thread_local! {
    pub(super) static MOBILE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct Application;

impl Application {
    fn enter() -> Self {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        assert!(!MOBILE.replace(true));
        Self
    }
}

impl Drop for Application {
    fn drop(&mut self) {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        MOBILE.set(false);
    }
}

struct Time;

impl Clock for Time {
    fn now(&self) -> u64 {
        1_767_225_600
    }
}

fn permissions(path: &Path, bits: u32) -> Result<()> {
    Ok(fs::set_permissions(path, Permissions::from_mode(bits))?)
}

#[test]
fn a_shared_mobile_parent_blocks_creation_and_discovery_without_reserving_a_lock() -> Result<()> {
    let _app = Application::enter();
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state");
    permissions(dir.path(), 0o720)?;
    assert!(matches!(
        SqliteStore::create(&path, Time),
        Err(StoreError::Unauthorized)
    ));
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    permissions(dir.path(), 0o700)?;
    let new = SqliteStore::create(&path, Time)?;
    assert_eq!(
        fs::metadata(dir.path().join("state.ito-lock"))?
            .permissions()
            .mode()
            & 0o077,
        0
    );
    let history = new.history();
    new.close()?;
    fs::remove_file(dir.path().join("state.ito-lock"))?;
    permissions(dir.path(), 0o702)?;
    assert!(matches!(
        SqliteStore::open(&path, None, Time),
        Err(StoreError::Unauthorized)
    ));
    assert!(!dir.path().join("state.ito-lock").exists());
    permissions(dir.path(), 0o700)?;
    let reopened = SqliteStore::open(&path, None, Time)?;
    assert_eq!(reopened.history(), history);
    reopened.close()
}

#[test]
fn mobile_backup_and_restore_verify_both_directories_before_publication() -> Result<()> {
    let _app = Application::enter();
    let live = crate::fixture::tempdir()?;
    let saved = crate::fixture::tempdir()?;
    permissions(live.path(), 0o700)?;
    permissions(saved.path(), 0o700)?;
    let path = live.path().join("state");
    let backup = saved.path().join("backup");
    let store = SqliteStore::create(&path, Time)?;
    let history = store.history();
    permissions(saved.path(), 0o702)?;
    assert!(matches!(
        store.backup(&backup),
        Err(StoreError::Unauthorized)
    ));
    assert_eq!(fs::read_dir(saved.path())?.count(), 0);
    permissions(saved.path(), 0o700)?;
    store.backup(&backup)?;
    store.close()?;
    let bytes = fs::read(&path)?;
    let copy = fs::read(&backup)?;
    for changed in [live.path(), saved.path()] {
        permissions(changed, 0o720)?;
        assert!(matches!(
            SqliteStore::restore(&path, &backup, None, Time),
            Err(StoreError::Unauthorized)
        ));
        permissions(changed, 0o700)?;
        assert_eq!(fs::read(&path)?, bytes);
        assert_eq!(fs::read(&backup)?, copy);
        assert_eq!(fs::read_dir(saved.path())?.count(), 1);
    }
    // The displacement lock has its own name even on an uninterrupted restore.
    let existing = live.path().join("foreign");
    fs::write(&existing, b"preserved")?;
    let lock = live.path().join("state.ito-old.ito-lock");
    fs::hard_link(&existing, &lock)?;
    assert!(matches!(
        SqliteStore::restore(&path, &backup, None, Time),
        Err(StoreError::Unauthorized)
    ));
    assert_eq!(fs::read(&path)?, bytes);
    assert_eq!(fs::read(&existing)?, b"preserved");
    fs::remove_file(lock)?;
    let restored = SqliteStore::restore(&path, &backup, None, Time)?;
    assert_eq!(history.profile, restored.history().profile);
    assert_ne!(history.epoch, restored.history().epoch);
    restored.close()
}

#[test]
fn mobile_paths_cannot_follow_aliases_or_share_journals_and_locks() -> Result<()> {
    let _app = Application::enter();
    let dir = crate::fixture::tempdir()?;
    let parent = dir.path().join("private");
    fs::create_dir(&parent)?;
    permissions(&parent, 0o700)?;
    let alias = dir.path().join("alias");
    symlink(&parent, &alias)?;
    for path in [
        alias.join("state"),
        parent.join("./state"),
        parent.join("../private/state"),
        PathBuf::from("relative"),
    ] {
        assert!(matches!(local_path(&path), Err(StoreError::Unauthorized)));
    }
    let victim = dir.path().join("foreign");
    fs::write(&victim, b"preserved")?;
    let path = parent.join("state");
    for suffix in ["", "-wal", "-shm", "-journal", ".ito-lock", ".ito-life"] {
        let entry = parent.join(format!("state{suffix}"));
        symlink(&victim, &entry)?;
        assert!(matches!(local_path(&path), Err(StoreError::Unauthorized)));
        fs::remove_file(&entry)?;
        fs::hard_link(&victim, &entry)?;
        assert!(matches!(local_path(&path), Err(StoreError::Unauthorized)));
        fs::remove_file(&entry)?;
        fs::write(&entry, b"content")?;
        permissions(&entry, 0o620)?;
        assert!(matches!(local_path(&path), Err(StoreError::Unauthorized)));
        fs::remove_file(&entry)?;
    }
    assert_eq!(fs::read(&victim)?, b"preserved");
    Ok(())
}
