//! Even a read-only SQLite opener can recreate the WAL index. Inspect a
//! private working copy under the writer lock and archive the originals.

use super::{archive, file, schema};
use crate::{Result, StoreError};
use ito_ports::store::{ProfileId, StoreEpoch};
use rusqlite::{Connection, ErrorCode, Row, types::ValueRef};
#[cfg(not(windows))]
use std::fs::File;
use std::{io, path::Path};

// A missing main file needs no move. A present file without a readable
// identity still owns its name and every one of its journals.
#[derive(Clone, Copy)]
pub(super) struct Displaced {
    pub(super) store_epoch: Option<StoreEpoch>,
}

pub(super) fn inspect(path: &Path, profile: ProfileId) -> Result<Option<Displaced>> {
    if !archive::present(path)? {
        return Ok(None);
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix("_").rand_bytes(5);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let parent = path.parent().ok_or(StoreError::Configuration)?;
    let directory = builder.tempdir_in(parent)?;
    #[cfg(windows)]
    let copy = private_copy(path, directory.path())?;
    #[cfg(not(windows))]
    let copy = directory.path().join("db");
    copy_file(path, &copy)?;
    for suffix in ["-wal", "-journal", "-shm"] {
        let source = archive::sibling(path, suffix);
        if archive::present(&source)? {
            if suffix == "-shm" {
                // Check access, but let SQLite rebuild this transient index.
                read_file(&source)?;
            } else {
                copy_file(&source, &archive::sibling(&copy, suffix))?;
            }
        }
    }
    let result = file::inspect_copy(&copy).and_then(|db| read_identity(&db, profile));
    directory.close()?;
    let store_epoch = match result {
        Ok(value) => value,
        Err(StoreError::Database(error))
            if matches!(
                error.sqlite_error_code(),
                Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
            ) =>
        {
            None
        }
        Err(error) => return Err(error),
    };
    Ok(Some(Displaced { store_epoch }))
}

#[cfg(windows)]
fn private_copy(path: &Path, temporary: &Path) -> Result<std::path::PathBuf> {
    use file::windows::{Directory, storage_error};
    use ito_winfs_sys::open::{Kind, child};
    // Elevated accounts can give a temporary directory an administrator
    // owner. SQLite needs an explicitly private parent for its own files.
    let directory = Directory::open(path)?;
    let name = temporary.file_name().ok_or(StoreError::Configuration)?;
    let outer = child(&directory.parent, name, Kind::Directory).map_err(storage_error)?;
    child(&outer, "p".as_ref(), Kind::CreateDirectory).map_err(storage_error)?;
    Ok(temporary.join("p").join("db"))
}

#[cfg(windows)]
use file::windows::read_file;

#[cfg(not(windows))]
fn read_file(path: &Path) -> Result<File> {
    file::check_file(path)?;
    Ok(File::open(path)?)
}

fn copy_file(source: &Path, target: &Path) -> Result<()> {
    let mut input = read_file(source)?;
    let length = input.metadata()?.len();
    #[cfg(windows)]
    let mut output = file::windows::create_inspection_file(target)?;
    #[cfg(not(windows))]
    let mut output = {
        file::reserve(target)?;
        File::options().write(true).open(target)?
    };
    if io::copy(&mut input, &mut output)? != length {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    Ok(())
}

fn read_identity(db: &Connection, profile: ProfileId) -> Result<Option<StoreEpoch>> {
    // A newer schema can still expose either identifier independently.
    // This observation can veto replacement or raise the floor. It never
    // authorizes opening the old database as an active store.
    let application: i32 = db.query_row("PRAGMA application_id", [], |row| row.get(0))?;
    if application == schema::BACKUP {
        return Err(StoreError::WrongEpoch);
    }
    if !db
        .prepare(
            "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='store_meta' COLLATE NOCASE",
        )?
        .exists([])?
    {
        return Ok(None);
    }
    let mut metadata = db.prepare("SELECT * FROM main.store_meta")?;
    let mut rows = metadata.query([])?;
    let mut highest = 0;
    while let Some(row) = rows.next()? {
        if let Some(owner) = positive(row, "profile_id")?
            && owner != profile.get()
        {
            return Err(StoreError::WrongProfile);
        }
        if let Some(value) = positive(row, "store_epoch")? {
            highest = highest.max(value);
        }
    }
    Ok(StoreEpoch::new(highest))
}

fn positive(row: &Row<'_>, name: &str) -> Result<Option<u64>> {
    let Ok(column) = row.as_ref().column_index(name) else {
        return Ok(None);
    };
    Ok(match row.get_ref(column)? {
        ValueRef::Integer(value) if value > 0 => Some(value as u64),
        _ => None,
    })
}
