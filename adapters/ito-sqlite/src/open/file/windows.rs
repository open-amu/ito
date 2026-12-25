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

pub(crate) fn storage_error(error: io::Error) -> StoreError {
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

pub(crate) fn check_names(path: &Path) -> io::Result<()> {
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

/// Resolve the stored long name before deriving a lock or WAL name. Do
/// not canonicalize the input first, as that would hide a junction.
pub(crate) fn local_path(path: &Path) -> Result<PathBuf> {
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
        Err(StoreError::Missing) => return Ok(path),
        result => result?,
    };
    let name = handles::normalized_name(&file).map_err(storage_error)?;
    let resolved = path.with_file_name(&name);
    check_names(&resolved).map_err(storage_error)?;
    let other = existing(&directory.parent, &name, Kind::Read)?;
    if handles::identity(&file)? != handles::identity(&other)? {
        return Err(StoreError::Configuration);
    }
    Ok(resolved)
}

/// The caller locks the entire returned file and owns the directory
/// handles for the lifetime of both connections. Never truncate a lock.
pub(crate) fn profile_lock(path: &Path) -> Result<(File, Directory)> {
    let directory = Directory::open(path)?;
    let mut name = leaf(path)?.to_owned();
    name.push(LOCK);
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
    file.sync_all()?;
    flush_directory(&flush).map_err(|_| StoreError::OutcomeUnknown)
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
