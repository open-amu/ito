//! Validate the database file and its sidecars before opening or initializing SQLite.

#[cfg(windows)]
pub(super) mod windows;
#[cfg(windows)]
pub(crate) use windows::local_path;
#[cfg(windows)]
pub(super) use windows::{check_file, check_vacant, reserve};

use std::path::Path;
#[cfg(not(any(windows, target_os = "android", target_os = "ios")))]
use std::path::PathBuf;
#[cfg(not(windows))]
use std::{fs::OpenOptions, io::ErrorKind};

use rusqlite::{Connection, OpenFlags, config::DbConfig};

use crate::{Result, StoreError};

#[cfg(any(target_os = "android", target_os = "ios", all(test, unix)))]
mod mobile;
#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) use mobile::local_path;
#[cfg(all(test, unix))]
mod tests;

pub(super) fn check_build() -> Result<()> {
    // Releases before 3.51.3 have a defect when the WAL is reset. Check the
    // library that was actually linked.
    if rusqlite::version_number() < 3_051_003 {
        return Err(StoreError::UnsupportedBuild);
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "android", target_os = "ios")))]
pub(crate) fn local_path(path: &Path) -> Result<PathBuf> {
    #[cfg(all(test, unix))]
    if mobile::is_active() {
        return mobile::local_path(path);
    }
    let name = path.file_name().ok_or(StoreError::Configuration)?;
    let absolute = std::path::absolute(path)?;
    let parent = absolute.parent().ok_or(StoreError::Configuration)?;
    Ok(parent.canonicalize()?.join(name))
}

#[cfg(not(windows))]
pub(crate) fn lock_options(_path: &Path) -> Result<OpenOptions> {
    #[cfg(any(target_os = "android", target_os = "ios", all(test, unix)))]
    if mobile::is_active() {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        // Restore also locks the displaced name. Audit that family of
        // files before acquiring its lock, even when the main file is absent.
        if mobile::local_path(_path)? != _path {
            return Err(StoreError::Unauthorized);
        }
        let mut options = OpenOptions::new();
        options
            .mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NOCTTY | OFlags::NONBLOCK).bits() as i32);
        return Ok(options);
    }
    Ok(OpenOptions::new())
}

#[cfg(not(windows))]
pub(super) fn check_vacant(path: &Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut candidate = path.as_os_str().to_owned();
        candidate.push(suffix);
        match Path::new(&candidate).symlink_metadata() {
            Ok(_) => return Err(StoreError::AlreadyExists),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub(super) fn reserve(path: &Path) -> Result<()> {
    // Never attach an abandoned journal to a new store of the same name.
    check_vacant(path)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(StoreError::AlreadyExists),
        Err(e) => Err(e.into()),
    }
}

#[cfg(not(windows))]
pub(super) fn check_file(path: &Path) -> Result<()> {
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(StoreError::Missing),
        Err(e) => return Err(e.into()),
    };
    if !metadata.is_file() {
        return Err(StoreError::Configuration);
    }
    // A second name for the same file would select a different writer lock
    // and WAL. Resolve parent aliases, but refuse a linked database itself.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(StoreError::Configuration);
        }
    }
    Ok(())
}

fn connect(path: &Path, access: OpenFlags) -> Result<Connection> {
    #[cfg(not(windows))]
    check_file(path)?;
    #[cfg(windows)]
    let _pinned = windows::pin(path)?;
    let flags = access | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = Connection::open_with_flags(path, flags)?;
    db.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA foreign_keys = ON;")?;
    // Without stable plans, binding 0 or 1 to a filtered join re-prepares
    // the cached statement on its next step. Rechecks bind such values.
    if !db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG, true)? {
        return Err(StoreError::UnsupportedBuild);
    }
    Ok(db)
}

pub(super) fn read_only(path: &Path) -> Result<Connection> {
    let db = connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA query_only = ON;")?;
    Ok(db)
}

// Only the isolated inspection copy can roll back a hot journal.
pub(super) fn inspect_copy(path: &Path) -> Result<Connection> {
    let db = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch("PRAGMA query_only = ON;")?;
    Ok(db)
}

pub(super) fn write_connection(path: &Path) -> Result<Connection> {
    let db = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;")?;
    let mode: String = db.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
    let sync: i32 = db.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
    let foreign_keys: bool = db.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") || sync != 2 || !foreign_keys {
        return Err(StoreError::Configuration);
    }
    Ok(db)
}

pub(super) fn check_integrity(db: &Connection) -> Result<()> {
    let check: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    let broken_reference = db.prepare("PRAGMA foreign_key_check")?.exists([])?;
    if check != "ok" || broken_reference {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
