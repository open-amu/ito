//! Even a read-only SQLite opener can recreate the WAL index. Inspect a
//! private working copy under the writer lock and archive the originals.

mod identity;
#[cfg(test)]
mod tests;

use super::{archive, file, schema};
use crate::{Registration, Result, StoreError, files};
use ito_ports::store::{ProfileId, StoreEpoch};
use rusqlite::{Error, ErrorCode};
#[cfg(not(windows))]
use std::fs::File;
use std::{
    io::{self, Read},
    path::Path,
};

// A missing main file needs no move. A present file without a readable
// identity still owns its name and every one of its journals.
#[derive(Clone, Copy)]
pub(super) struct Displaced {
    pub(super) store_epoch: Option<StoreEpoch>,
}

pub(super) fn inspect(
    path: &Path,
    profile: ProfileId,
    registration: Registration<'_>,
) -> Result<Option<Displaced>> {
    inspect_original(path, profile, registration, |_| Ok(()))
}

pub(super) fn inspect_original(
    path: &Path,
    profile: ProfileId,
    registration: Registration<'_>,
    inspect: impl FnOnce(&rusqlite::Connection) -> Result<()>,
) -> Result<Option<Displaced>> {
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
    let complete = whole_main(&copy)?;
    let mut intact = true;
    for suffix in ["-wal", "-journal", "-shm"] {
        let source = archive::sibling(path, suffix);
        if archive::present(&source)? {
            if suffix == "-shm" {
                // Check access, but let SQLite rebuild this transient index.
                read_file(&source)?;
            } else {
                let journal = archive::sibling(&copy, suffix);
                copy_file(&source, &journal)?;
                if suffix == "-wal" && unsupported_wal(&journal)? {
                    // Inspect the last main-file identity. SQLite reports
                    // CANTOPEN for this format and also for real I/O errors.
                    intact = false;
                    std::fs::remove_file(journal)?;
                }
            }
        }
    }
    let result = file::inspect_copy(&copy).and_then(|db| {
        let result = match identity::read(&db, profile) {
            Err(StoreError::Database(error)) if unreadable(&error) => None,
            other => other?,
        };
        if let Registration::Downloads { roots, .. } = registration {
            // A readable omitted claim can veto replacement even if damage
            // elsewhere rules out a survey. Keep any known epoch floor.
            let checked = schema::check_claim_tables(&db)
                .and_then(|()| files::check_claimed_roots(&db, roots));
            match checked {
                Ok(()) => {}
                Err(StoreError::Corrupt | StoreError::UnsupportedFormat) => return Ok(result),
                Err(StoreError::Database(error)) if unreadable(&error) => return Ok(result),
                Err(error) => return Err(error),
            }
        }
        if intact && complete && result.is_some() {
            inspect(&db)?;
        }
        Ok(result)
    });
    directory.close()?;
    let store_epoch = match result {
        Ok(value) => value,
        Err(StoreError::Database(error)) if unreadable(&error) => None,
        Err(error) => return Err(error),
    };
    Ok(Some(Displaced { store_epoch }))
}

fn unreadable(error: &Error) -> bool {
    // Schema formats newer than four have no dedicated SQLite result
    // code. Never suppress other uses of SQLITE_ERROR or CANTOPEN.
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    ) || matches!(error, Error::SqliteFailure(code, Some(reason))
        if code.extended_code.get() == rusqlite::ffi::SQLITE_ERROR && reason == "unsupported file format")
}

// A WAL can supply even page one of a truncated main file. Check the
// private copy before opening SQLite, which can replay or checkpoint it.
// Only an inventory needs this evidence. Readable claims and epochs
// must still constrain the replacement.
fn whole_main(path: &Path) -> Result<bool> {
    let mut main = read_file(path)?;
    let length = main.metadata()?.len();
    let mut header = [0; 100];
    if length < header.len() as u64 {
        return Ok(false);
    }
    main.read_exact(&mut header)?;
    if &header[..16] != b"SQLite format 3\0" {
        return Ok(false);
    }
    // SQLite encodes 64 KiB as 1. Its in-header page count is valid
    // only when the change counter and version-valid-for number agree.
    let size = match u16::from_be_bytes([header[16], header[17]]) {
        1 => 65_536,
        n if n >= 512 && n.is_power_of_two() => u64::from(n),
        _ => return Ok(false),
    };
    let pages = u32::from_be_bytes([header[28], header[29], header[30], header[31]]);
    Ok(header[24..28] == header[92..96] && u64::from(pages) * size == length)
}

fn unsupported_wal(path: &Path) -> Result<bool> {
    let mut wal = read_file(path)?;
    if wal.metadata()?.len() <= 32 {
        return Ok(false);
    }
    // SQLite WAL header bytes 0..8 are always big-endian. A different
    // checksum byte order does not change the format number.
    let mut header = [0; 8];
    wal.read_exact(&mut header)?;
    Ok(matches!(header[..4], [0x37, 0x7f, 0x06, 0x82 | 0x83])
        && header[4..] != 3_007_000_u32.to_be_bytes())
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
