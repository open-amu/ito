//! A desktop lock belongs to the entire user session. A shared directory
//! or an alias cannot provide a stable private lock for all profiles.

use super::SecretServiceStore;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

#[test]
fn desktop_selection_accepts_only_the_private_session_directory_without_connecting() {
    let dir = tempfile::tempdir().expect("temporary parent");
    let private = dir.path().join("runtime");
    fs::create_dir(&private).expect("create");
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).expect("private");
    let store = SecretServiceStore::desktop(&private).expect("private");
    assert_eq!(store.alias, "default");
    assert!(!store.lock.exists());
    let alias = dir.path().join("alias");
    symlink(&private, &alias).expect("link");
    assert!(SecretServiceStore::desktop(&alias).is_err());
    fs::set_permissions(&private, fs::Permissions::from_mode(0o755)).expect("shared");
    assert!(SecretServiceStore::desktop(&private).is_err());
    assert!(SecretServiceStore::desktop(&private.join("missing")).is_err());
}
