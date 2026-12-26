//! SQLite opens files by name on Windows. Reject aliases and untrusted
//! directories before choosing a profile lock or touching a journal.

#[path = "sqlite/backup.rs"]
mod backup;

use std::{fs, path::Path, process::Command};

use ito_contracts::{ManagedDir, create_private_directory};
use ito_ports::{clock::Clock, store::StoreEpoch};
use ito_sqlite::{OpenMode, SqliteStore, StoreError};

use super::{pin, profile};

struct Fixed;

impl Clock for Fixed {
    fn now(&self) -> u64 {
        1_800_000_000
    }
}

fn store_epoch(number: u64) -> StoreEpoch {
    StoreEpoch::new(number).expect("store epoch")
}

fn create() -> OpenMode {
    OpenMode::Create {
        profile: profile(),
        epoch: store_epoch(1),
    }
}

fn existing(number: u64) -> OpenMode {
    OpenMode::Existing {
        profile: profile(),
        epoch: store_epoch(number),
    }
}

fn refused(path: &Path, mode: OpenMode) {
    let error = SqliteStore::open(path, mode, Fixed).err();
    assert!(
        matches!(error, Some(StoreError::Configuration)),
        "{error:?}"
    );
}

fn grant(directory: &Path, entry: &str) {
    // The null SID identifies no account. Its ACE violates the write policy.
    let output = Command::new("icacls.exe")
        .arg(directory)
        .args(["/grant", entry])
        .output()
        .expect("set test directory permissions");
    assert!(output.status.success(), "{output:?}");
}

fn untrust(directory: &Path) {
    grant(directory, "*S-1-0-0:W");
    assert!(ito_winfs_sys::check_private(&pin(directory)).is_err());
}

fn protected(path: &Path) {
    ito_winfs_sys::check_protected(&pin(path)).expect("private file with a protected DACL");
}

#[test]
fn an_untrusted_directory_blocks_creation_before_even_the_profile_lock() {
    let dir = ManagedDir::new().expect("private directory");
    untrust(dir.path());
    refused(&dir.path().join("state.db"), create());
    assert_eq!(fs::read_dir(dir.path()).expect("unchanged").count(), 0);
}

#[test]
fn an_inherit_only_write_grant_would_expose_sqlite_sidecars_and_blocks_creation() {
    let dir = ManagedDir::new().expect("private directory");
    grant(dir.path(), "*S-1-0-0:(OI)(IO)W");
    ito_winfs_sys::check_private(&pin(dir.path())).expect("directory itself remains private");
    refused(&dir.path().join("state.db"), create());
    assert_eq!(fs::read_dir(dir.path()).expect("unchanged").count(), 0);
}

#[test]
fn losing_directory_privacy_blocks_reopen_without_changing_the_database() {
    let dir = ManagedDir::new().expect("private directory");
    let path = dir.path().join("state.db");
    let original = SqliteStore::open(&path, create(), Fixed).expect("create");
    original.close().expect("close");
    let before = fs::read(&path).expect("main database");
    let count = || fs::read_dir(dir.path()).expect("entries").count();
    let entries = count();
    untrust(dir.path());
    refused(&path, existing(1));
    assert_eq!(count(), entries);
    assert_eq!(fs::read(path).expect("untouched"), before);
}

#[test]
fn a_new_database_blocks_inherited_permissions_even_in_a_private_directory() {
    let dir = ManagedDir::new().expect("private directory");
    let path = dir.path().join("state.db");
    let store = SqliteStore::open(&path, create(), Fixed).expect("create");
    protected(&path);
    assert!(!super::sparse::sparse(&path));
    store.close().expect("close");
    dir.close().expect("all pins released");
}

#[test]
fn a_junction_above_the_private_directory_cannot_redirect_creation() {
    let dir = ManagedDir::new().expect("private directory");
    let target = dir.path().join("real");
    let child = target.join("child");
    create_private_directory(&target).expect("ancestor");
    create_private_directory(&child).expect("private child");
    let output = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/j", "alias", "real"])
        .current_dir(dir.path())
        .output()
        .expect("create junction");
    assert!(output.status.success(), "{output:?}");
    let alias = dir.path().join("alias").join("child");
    assert!(alias.is_dir());
    refused(&alias.join("state.db"), create());
    assert_eq!(fs::read_dir(&child).expect("unchanged").count(), 0);
}

#[test]
fn a_second_name_for_the_database_cannot_select_another_wal() {
    let dir = ManagedDir::new().expect("private directory");
    let path = dir.path().join("state.db");
    let alias = dir.path().join("alias.db");
    let source = SqliteStore::open(&path, create(), Fixed).expect("create");
    source.close().expect("close");
    fs::hard_link(&path, &alias).expect("database alias");
    let before = fs::read(&path).expect("original contents");
    refused(&alias, existing(1));
    refused(&path, existing(1));
    assert_eq!(fs::read(&path).expect("untouched"), before);
    assert!(!dir.path().join("alias.db-wal").exists());
    assert!(!dir.path().join("alias.db-shm").exists());
}

#[test]
fn a_linked_sidecar_is_rejected_before_sqlite_can_change_its_contents() {
    use ito_winfs_sys::open::{Kind, child};

    for name in ["state.db-wal", "state.db-shm", "state.db-journal"] {
        let dir = ManagedDir::new().expect("private directory");
        let path = dir.path().join("state.db");
        let store = SqliteStore::open(&path, create(), Fixed).expect("create");
        store.close().expect("close");
        // A final read-only connection can leave a real WAL and SHM behind.
        let sidecar = dir.path().join(name);
        if !sidecar.exists() {
            child(&pin(dir.path()), name.as_ref(), Kind::CreateFile).expect("private sidecar");
            fs::write(&sidecar, b"foreign").expect("sidecar bytes");
        }
        let alias = dir.path().join("alias");
        fs::hard_link(&sidecar, &alias).expect("sidecar alias");
        let before = fs::read(&alias).expect("sidecar contents");
        refused(&path, existing(1));
        assert_eq!(fs::read(&alias).expect("untouched alias"), before);
        assert_eq!(fs::read(sidecar).expect("retained sidecar"), before);
    }
}

#[test]
fn a_profile_lock_with_a_second_name_cannot_admit_a_writer() {
    let dir = ManagedDir::new().expect("private directory");
    let path = dir.path().join("state.db");
    let store = SqliteStore::open(&path, create(), Fixed).expect("create");
    store.close().expect("close");
    let lock = dir.path().join("state.db.ito-lock");
    let alias = dir.path().join("alias");
    fs::hard_link(&lock, &alias).expect("lock alias");
    refused(&path, existing(1));
    fs::remove_file(alias).expect("remove alias");
    let next = SqliteStore::open(&path, existing(1), Fixed).expect("single lock again");
    next.close().expect("close");
}

#[test]
fn the_profile_holds_its_directory_and_lock_through_verbatim_reopen() {
    let dir = ManagedDir::new().expect("private directory");
    let path = dir.path().join("original database.db");
    let store = SqliteStore::open(&path, create(), Fixed).expect("create");
    let alias = fs::canonicalize(&path).expect("verbatim path");
    assert!(matches!(
        SqliteStore::open(&alias, existing(1), Fixed),
        Err(StoreError::Busy)
    ));
    let other = dir.path().with_file_name("moved");
    assert!(fs::rename(dir.path(), &other).is_err());
    store.close().expect("close");
    let next = SqliteStore::open(&alias, existing(1), Fixed).expect("reopen");
    next.close().expect("close");
    fs::rename(dir.path(), &other).expect("released directory");
    fs::rename(&other, dir.path()).expect("restore fixture");
}

#[test]
fn a_profile_must_leave_room_for_an_upgrade_backup_and_its_lock() {
    use std::os::windows::ffi::OsStrExt;

    let dir = ManagedDir::new().expect("private directory");
    let base = dir.path().as_os_str().encode_wide().count();
    let stem = "x".repeat(231 - base - 1 - 2);
    let too_long = dir.path().join(format!("{stem}🗂x"));
    assert!(matches!(
        SqliteStore::open(&too_long, create(), Fixed),
        Err(StoreError::OutOfRange)
    ));
    assert_eq!(fs::read_dir(dir.path()).expect("unchanged").count(), 0);
    let path = dir.path().join(format!("{stem}🗂"));
    let store = SqliteStore::open(&path, create(), Fixed).expect("231 UTF-16 units");
    store.close().expect("close");
    let next = SqliteStore::open(&path, existing(1), Fixed).expect("reopen");
    next.close().expect("close");
}
