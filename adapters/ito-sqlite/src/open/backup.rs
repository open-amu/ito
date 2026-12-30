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

use super::{OpenMode, file, schema};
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
    publish(db, &path, None, || {
        // Only the named fixture thread has a gate in its private test directory.
        // The snapshot is complete and the source connection is still checked out.
        #[cfg(feature = "backup-fixture")]
        if std::thread::current().name() == Some("ito-test-staged-backup")
            && destination
                .file_name()
                .is_some_and(|name| name == "copy.db")
        {
            let gate = std::fs::File::open(path.with_extension("gate"))?;
            std::fs::File::create_new(path.with_extension("ready"))?;
            gate.lock_shared()?;
        }
        Ok(())
    })
}

// The source stays isolated. A failed activation never becomes visible
// under the active database name.
pub(super) fn restore(
    db: &Connection,
    path: &Path,
    mode: OpenMode,
    preserve: impl FnOnce() -> Result<()>,
) -> Result<()> {
    publish(db, path, Some(mode), preserve)
}

#[cfg(not(windows))]
fn publish(
    db: &Connection,
    path: &Path,
    restore: Option<OpenMode>,
    preserve: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if restore.is_none() {
        file::check_vacant(path)?;
    }
    let parent = path.parent().ok_or(StoreError::Configuration)?;
    let staging = tempfile::NamedTempFile::new_in(parent)?;
    copy(db, staging.path(), restore)?;
    staging.as_file().sync_all()?;
    preserve()?;
    file::check_vacant(path)?;
    staging.persist_noclobber(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    std::fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| StoreError::OutcomeUnknown)?;
    Ok(())
}

fn copy(db: &Connection, path: &Path, restore: Option<OpenMode>) -> Result<()> {
    let mut output = file::write_connection(path)?;
    {
        let copy = Backup::new(db, &mut output)?;
        match copy.step(-1)? {
            StepResult::Done => {}
            StepResult::Busy | StepResult::Locked => return Err(StoreError::Busy),
            _ => return Err(StoreError::Corrupt),
        }
    }
    if let Some(mode) = restore {
        // The original backup remains available across upgrades. Recheck its
        // identity and structure in the copied snapshot before any mutation.
        let tx = output.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let schema_version = schema::preflight(&tx, mode)?;
        schema::check_objects(&tx, schema_version)?;
        schema::activate(&tx, mode, schema_version)?;
        tx.commit()?;
    } else {
        output.pragma_update(None, "application_id", schema::BACKUP)?;
    }
    file::check_integrity(&output)?;
    // The published file must stand on its own, without WAL sidecars.
    let blocked: bool = output.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    if blocked {
        return Err(StoreError::Busy);
    }
    output.close().map_err(|(_, error)| error)?;
    Ok(())
}
