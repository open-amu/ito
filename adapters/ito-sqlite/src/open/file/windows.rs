//! SQLite's Windows VFS ignores NOFOLLOW. Pin the directories and check
//! each file through its parent before SQLite can open it by name.

mod directory;

use std::{
    ffi::OsStr,
    fs::File,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use ito_winfs_sys::{
    Failure, check_path, check_protected, classify, flush_directory, handles,
    open::{self, Kind},
};

use crate::{Result, StoreError};
pub(crate) use directory::Directory;

const SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];
const LOCK: &str = ".ito-lock";

pub(in crate::open) fn storage_error(error: io::Error) -> StoreError {
    match error.kind() {
        ErrorKind::NotFound => StoreError::Missing,
        ErrorKind::AlreadyExists => StoreError::AlreadyExists,
        ErrorKind::InvalidInput | ErrorKind::InvalidData | ErrorKind::Unsupported => {
            StoreError::Configuration
        }
        _ => match classify(&error) {
            Failure::Unauthorized => StoreError::Configuration,
            Failure::Busy => StoreError::Busy,
            Failure::OutOfRange => StoreError::OutOfRange,
            Failure::Full | Failure::Unavailable => StoreError::Io(error),
        },
    }
}

fn leaf(path: &Path) -> Result<&OsStr> {
    path.file_name().ok_or(StoreError::Configuration)
}

pub(in crate::open) fn check_names(path: &Path) -> io::Result<()> {
    check_path(path)?;
    // The profile lock has the longest suffix, including SQLite's journals.
    let mut longest = path.as_os_str().to_owned();
    longest.push(LOCK);
    check_path(Path::new(&longest))
}

fn existing(parent: &File, name: &OsStr, kind: Kind) -> Result<File> {
    let file = open::child(parent, name, kind).map_err(storage_error)?;
    handles::check_kind(&file, false).map_err(storage_error)?;
    Ok(file)
}

fn create(parent: &File, name: &OsStr) -> Result<File> {
    let file = open::child(parent, name, Kind::CreateFile).map_err(storage_error)?;
    handles::check_kind(&file, false).map_err(storage_error)?;
    check_protected(&file).map_err(storage_error)?;
    Ok(file)
}

/// The synchronous opener owns one directory chain and at most one
/// existing database handle until both connections open or it fails.
pub(crate) struct Pins {
    _directory: Directory,
    _main: Option<File>,
}

/// A missing short name may resolve to a long name by the time the
/// process acquires a lock. Only creation can lock a vacant name, and
/// its exclusive reservation still has to win after locking.
pub(in crate::open) fn profile_path(path: &Path, allow_missing: bool) -> Result<(PathBuf, Pins)> {
    let (path, pins) = resolve(path, allow_missing)?;
    // Only a profile needs room for the longest upgrade backup name.
    let mut backup = path.as_os_str().to_owned();
    backup.push(".before-v999-99.bak");
    check_names(Path::new(&backup)).map_err(storage_error)?;
    Ok((path, pins))
}

pub(crate) fn local_path(path: &Path) -> Result<PathBuf> {
    resolve(path, true).map(|(path, _)| path)
}

// Resolving the input through canonicalize would hide a junction.
fn resolve(path: &Path, allow_missing: bool) -> Result<(PathBuf, Pins)> {
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        if path.has_root() || path.as_os_str().is_empty() {
            return Err(StoreError::Configuration);
        }
        std::env::current_dir()?.join(path)
    };
    let directory = Directory::open(&path)?;
    let file = match existing(&directory.parent, leaf(&path)?, Kind::Read) {
        Err(StoreError::Missing) if allow_missing => {
            return Ok((
                path,
                Pins {
                    _directory: directory,
                    _main: None,
                },
            ));
        }
        result => result?,
    };
    let name = handles::normalized_name(&file).map_err(storage_error)?;
    let resolved = path.with_file_name(&name);
    check_names(&resolved).map_err(storage_error)?;
    let other = existing(&directory.parent, &name, Kind::Read)?;
    if handles::identity(&file)? != handles::identity(&other)? {
        return Err(StoreError::Configuration);
    }
    Ok((
        resolved,
        Pins {
            _directory: directory,
            _main: Some(file),
        },
    ))
}

/// The caller locks the entire returned file and owns the directory
/// handles for the lifetime of both connections. Never truncate a lock.
pub(crate) fn profile_lock(path: &Path) -> Result<(File, Directory)> {
    let directory = Directory::open(path)?;
    open::check_local_directory(&directory.parent).map_err(storage_error)?;
    lock_in(directory, path, LOCK)
}

// The profile lock already pins the admitted parent. The lifetime lock
// needs its own pins because it may outlive the SQLite connections.
pub(crate) fn sidecar_lock(path: &Path, suffix: &str) -> Result<(File, Directory)> {
    lock_in(Directory::open(path)?, path, suffix)
}

fn lock_in(directory: Directory, path: &Path, suffix: &str) -> Result<(File, Directory)> {
    let mut name = leaf(path)?.to_owned();
    name.push(suffix);
    let acquire = || existing(&directory.parent, &name, Kind::Positioned);
    let file = match acquire() {
        Err(StoreError::Missing) => match create(&directory.parent, &name) {
            Err(StoreError::AlreadyExists) => acquire()?,
            result => result?,
        },
        result => result?,
    };
    Ok((file, directory))
}

pub(in crate::open) fn reserve(path: &Path) -> Result<()> {
    let directory = Directory::open(path)?;
    directory.check_vacant(path).map_err(storage_error)?;
    let flush = open::flush_handle(&directory.parent).map_err(storage_error)?;
    let file = create(&directory.parent, leaf(path)?)?;
    sync_reservation(&file, &flush)
}

pub(in crate::open) fn check_file(path: &Path) -> Result<()> {
    read_file(path).map(drop)
}

pub(crate) fn read_file(path: &Path) -> Result<File> {
    let directory = Directory::open(path)?;
    existing(&directory.parent, leaf(path)?, Kind::Read)
}

pub(in crate::open) fn create_inspection_file(path: &Path) -> Result<File> {
    let directory = Directory::open(path)?;
    create(&directory.parent, leaf(path)?)
}

pub(in crate::open) fn check_vacant(path: &Path) -> Result<()> {
    Directory::open(path)?
        .check_vacant(path)
        .map_err(storage_error)
}

fn sync_reservation(file: &File, flush: &File) -> Result<()> {
    // Both failures happen after exclusive creation. Neither rolls the
    // directory entry back, so a blind retry can collide with our file.
    file.sync_all()
        .and_then(|()| flush_directory(flush))
        .map_err(|_| StoreError::OutcomeUnknown)
}

pub(super) fn pin(path: &Path) -> Result<(Directory, File)> {
    let directory = Directory::open(path)?;
    let file = existing(&directory.parent, leaf(path)?, Kind::Read)?;
    for suffix in SIDECARS {
        let mut name = leaf(path)?.to_owned();
        name.push(suffix);
        // SQLite must be able to unlink sidecars during recovery and close.
        match existing(&directory.parent, &name, Kind::Read) {
            Ok(_) | Err(StoreError::Missing) => {}
            Err(error) => return Err(error),
        }
    }
    Ok((directory, file))
}

#[cfg(test)]
mod tests;
