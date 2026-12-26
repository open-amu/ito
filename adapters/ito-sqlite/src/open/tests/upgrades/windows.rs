//! A profile admitted at the Windows path limit must still support a
//! migration retry when the first backup already exists.

use std::{fs, os::windows::ffi::OsStrExt, path::Path};

use ito_ports::clock::Clock;
use rusqlite::{Connection, OpenFlags};

use super::{CURRENT, existing_mode, fixtures};
use crate::{
    Result, SqliteStore, StoreError,
    open::{backup, schema, tests::restore_mode},
};

struct Fixed;

impl Clock for Fixed {
    fn now(&self) -> u64 {
        125
    }
}

fn check_history(path: &Path, version: i32, backup: bool) -> Result<()> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    assert_eq!(schema::read_version(&db, backup)?, version);
    let task: i64 = db.query_row("SELECT task_id FROM tasks WHERE output_id = 5", [], |row| {
        row.get(0)
    })?;
    assert_eq!(task, (11_i64 << 32) | 44);
    Ok(())
}

#[test]
fn the_longest_profile_upgrades_without_replacing_the_previous_backup() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let base = dir.path().as_os_str().encode_wide().count();
    let name = "x".repeat(231 - base - 1 - 2) + "🗂";
    let path = dir.path().join(&name);
    let first = dir.path().join(format!("{name}.before-v12.bak"));
    let retry = dir.path().join(format!("{name}.before-v12-2.bak"));
    // Model a prior attempt that completed publication but never upgraded.
    backup(&fixtures::v12_uncertain_create(&path)?, &first)?;
    let original = fs::read(&first)?;

    SqliteStore::open(&path, existing_mode(), Fixed)?.close()?;
    assert_eq!(fs::read(&first)?, original);
    check_history(&retry, 12, true)?;
    check_history(&path, CURRENT, false)?;
    SqliteStore::open(&path, existing_mode(), Fixed)?.close()?;

    // A backup can be longer than a profile. Do not claim a lock on it
    // until the host has copied it to a shorter path for activation.
    let entries = fs::read_dir(dir.path())?.count();
    assert!(matches!(
        SqliteStore::open(&retry, restore_mode(12), Fixed),
        Err(StoreError::OutOfRange)
    ));
    assert_eq!(fs::read_dir(dir.path())?.count(), entries);
    let short = dir.path().join("restore.db");
    fs::copy(&retry, &short)?;
    SqliteStore::open(&short, restore_mode(12), Fixed)?.close()?;
    check_history(&short, CURRENT, false)
}

#[test]
fn a_profile_at_the_old_limit_is_rejected_before_locking_or_migration() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let base = dir.path().as_os_str().encode_wide().count();
    let name = "x".repeat(250 - base - 1 - 2) + "🗂";
    let path = dir.path().join(&name);
    fixtures::v12_uncertain_create(&path)?;
    assert!(matches!(
        SqliteStore::open(&path, existing_mode(), Fixed),
        Err(StoreError::OutOfRange)
    ));
    assert!(!dir.path().join(format!("{name}.ito-lock")).try_exists()?);
    check_history(&path, 12, false)
}
