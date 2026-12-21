//! A path component is only ever resolved relative to a pinned directory.
//! Refuse links and non-regular leaves before granting access to file data.

use std::{ffi::OsStr, fs::File, os::unix::fs::MetadataExt};

use ito_ports::store::StoreFailure;
use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags, mkdirat, openat, statat},
    io::Errno,
    process::geteuid,
};

use crate::Result;

const ANCHOR: OFlags = OFlags::CLOEXEC
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);

pub(super) fn failure(error: Errno) -> StoreFailure {
    match error {
        Errno::AGAIN | Errno::BUSY | Errno::MFILE | Errno::NFILE => StoreFailure::Busy,
        Errno::ACCESS
        | Errno::EXIST
        | Errno::ISDIR
        | Errno::LOOP
        | Errno::MLINK
        | Errno::NOTDIR
        | Errno::PERM
        | Errno::XDEV => StoreFailure::Unauthorized,
        Errno::NAMETOOLONG => StoreFailure::OutOfRange,
        Errno::NOSPC => StoreFailure::Full,
        _ => StoreFailure::Unavailable,
    }
}

/// Valid only while pinned on this mount. Never serialize this pair.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Object {
    pub(super) device: u64,
    pub(super) inode: u64,
}

pub(super) fn identity(file: &File) -> Result<Object> {
    let metadata = file.metadata().map_err(|_| StoreFailure::Unavailable)?;
    Ok(Object {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

pub(super) fn check_private(file: &File, device: u64) -> Result<()> {
    let metadata = file.metadata().map_err(|_| StoreFailure::Unavailable)?;
    validate(&metadata, device)
}

fn validate(metadata: &std::fs::Metadata, device: u64) -> Result<()> {
    if metadata.uid() != geteuid().as_raw()
        || metadata.mode() & 0o022 != 0
        || metadata.dev() != device
        || !(metadata.is_dir() || metadata.is_file() && metadata.nlink() == 1)
    {
        return Err(StoreFailure::Unauthorized);
    }
    Ok(())
}

pub(super) fn check_identity(file: &File, expected: Object) -> Result<()> {
    verified_length(file, expected).map(drop)
}

// Reuse the descriptor identity check for the writer's EOF observation.
pub(super) fn verified_length(file: &File, expected: Object) -> Result<u64> {
    let metadata = file.metadata().map_err(|_| StoreFailure::Unavailable)?;
    validate(&metadata, expected.device)?;
    if metadata.ino() != expected.inode {
        return Err(StoreFailure::Unauthorized);
    }
    Ok(metadata.len())
}

pub(super) fn directory(parent: &File, name: &OsStr) -> Result<File> {
    openat(
        parent,
        name,
        ANCHOR | OFlags::RDONLY | OFlags::DIRECTORY,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(failure)
}

pub(super) fn create_directory(parent: &File, name: &str) -> Result<()> {
    mkdirat(parent, name, Mode::RWXU).map_err(failure)?;
    sync(parent)
}

pub(super) fn create_file(parent: &File, name: &str) -> Result<File> {
    let flags = ANCHOR | OFlags::CREATE | OFlags::EXCL | OFlags::RDWR;
    let file = openat(parent, name, flags, Mode::RUSR | Mode::WUSR)
        .map(File::from)
        .map_err(failure)?;
    check_private(&file, identity(parent)?.device)?;
    Ok(file)
}

pub(super) fn entry_exists(parent: &File, name: &str) -> Result<bool> {
    match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(error) => Err(failure(error)),
    }
}

pub(super) fn open_file(parent: &File, name: &str, access: OFlags) -> Result<File> {
    let info = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(failure)?;
    if FileType::from_raw_mode(info.st_mode) != FileType::RegularFile || info.st_nlink != 1 {
        return Err(StoreFailure::Unauthorized);
    }
    let file = openat(
        parent,
        name,
        ANCHOR | access | OFlags::NOCTTY,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(failure)?;
    if !file
        .metadata()
        .map_err(|_| StoreFailure::Unavailable)?
        .is_file()
    {
        return Err(StoreFailure::Unauthorized);
    }
    check_private(&file, identity(parent)?.device)?;
    Ok(file)
}

pub(super) fn sync(file: &File) -> Result<()> {
    file.sync_all().map_err(|_| StoreFailure::Unavailable)
}

pub(super) fn lock_error(error: std::fs::TryLockError) -> StoreFailure {
    match error {
        std::fs::TryLockError::WouldBlock => StoreFailure::Busy,
        std::fs::TryLockError::Error(_) => StoreFailure::Unavailable,
    }
}
