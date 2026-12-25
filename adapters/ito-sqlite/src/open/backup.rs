//! Copy from a SQLite snapshot, never from the main database file alone.

#[cfg(windows)]
mod windows;

use std::path::Path;

use rusqlite::{
    Connection,
    backup::{Backup, StepResult},
};
#[cfg(windows)]
use windows::publish;

use super::{file, schema};
use crate::{Result, StoreError};

pub(super) fn before_upgrade(db: &Connection, path: &Path, version: i32) -> Result<()> {
    // A previous attempt can have published its backup and rolled back the
    // migration. Preserve that copy and take another one on retry.
    let mut suffix = format!(".before-v{version}");
    let mut attempt = 1_u64;
    loop {
        let mut name = path.as_os_str().to_owned();
        name.push(format!("{suffix}.bak"));
        match backup(db, Path::new(&name)) {
            Err(StoreError::AlreadyExists) => {
                attempt = attempt.checked_add(1).ok_or(StoreError::OutOfRange)?;
                suffix = format!(".before-v{version}-{attempt}");
            }
            result => return result,
        }
    }
}

/// Publish only a complete, checked backup. A normal open rejects the backup
/// marker until an isolated restore has installed a fresh storage epoch.
pub(crate) fn backup(db: &Connection, destination: &Path) -> Result<()> {
    let path = file::local_path(destination)?;
    publish(db, &path)
}

#[cfg(not(windows))]
fn publish(db: &Connection, path: &Path) -> Result<()> {
    file::check_vacant(path)?;
    let parent = path.parent().ok_or(StoreError::Configuration)?;
    let staging = tempfile::NamedTempFile::new_in(parent)?;
    copy(db, staging.path())?;
    staging.as_file().sync_all()?;
    staging.persist_noclobber(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

fn copy(db: &Connection, path: &Path) -> Result<()> {
    let mut output = file::write_connection(path)?;
    {
        let copy = Backup::new(db, &mut output)?;
        match copy.step(-1)? {
            StepResult::Done => {}
            StepResult::Busy | StepResult::Locked => return Err(StoreError::Busy),
            _ => return Err(StoreError::Corrupt),
        }
    }
    output.pragma_update(None, "application_id", schema::BACKUP)?;
    file::check_integrity(&output)?;
    // The published file must stand on its own, without WAL sidecars.
    let blocked: bool = output.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    if blocked {
        return Err(StoreError::Busy);
    }
    output.close().map_err(|(_, error)| error)?;
    Ok(())
}
