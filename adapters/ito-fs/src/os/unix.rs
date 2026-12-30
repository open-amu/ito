//! A path component is only ever resolved relative to a pinned directory.
//! Refuse links and non-regular leaves before granting access to file data.

use std::{ffi::OsStr, fs::File, os::unix::fs::MetadataExt};

use ito_ports::store::StoreFailure;
use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags, mkdirat, openat, statat},
    io::Errno,
    process::geteuid,
};

mod attributes;
mod lineage;
mod transfer;
pub(crate) use attributes::{check_stamp_support, create_stamp, read_stamp};
pub(crate) use lineage::{
    Lineage, VolumeId, check_empty, create_lineage, open_lineage, registration, verified_root,
    volume_id,
};
pub(crate) use transfer::{
    PinnedFile, append, pin_file, pinned_length, read, read_at, read_record, record_length,
    sync_writer, write_at, write_record, written,
};

use super::{LeaseMode, OpenMode, StampKind};
use crate::{Result, object::Object};

#[cfg(test)]
mod tests;

pub(crate) const ROOT_FORMAT: &[u8] = b"ito-root-v1";
pub(crate) const GROUP_FORMAT: &[u8] = b"ito-group-v1";
pub(crate) const INODE_BYTES: usize = size_of::<u64>();

const ANCHOR: OFlags = OFlags::CLOEXEC
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);

fn failure(error: Errno) -> StoreFailure {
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
        Errno::NOSPC | Errno::DQUOT => StoreFailure::Full,
        _ => StoreFailure::Unavailable,
    }
}

pub(crate) fn identity(file: &File) -> Result<Object> {
    let metadata = file.metadata().map_err(|_| StoreFailure::Unavailable)?;
    Ok(Object::new(metadata.dev(), metadata.ino().into()))
}

// The Unix v1 records have always carried exactly eight bytes per inode.
// Refuse a wider identity rather than letting two objects encode alike.
pub(crate) fn append_inode(bytes: &mut Vec<u8>, object: Object) -> Result<()> {
    let inode = u64::try_from(object.inode()).map_err(|_| StoreFailure::Unavailable)?;
    bytes.extend(inode.to_be_bytes());
    Ok(())
}

pub(crate) fn check_private(file: &File, device: u64) -> Result<()> {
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

pub(crate) fn check_identity(file: &File, expected: Object) -> Result<()> {
    verified_length(file, expected).map(drop)
}

// Reuse the descriptor identity check for the writer's EOF observation.
fn verified_length(file: &File, expected: Object) -> Result<u64> {
    let metadata = file.metadata().map_err(|_| StoreFailure::Unavailable)?;
    validate(&metadata, expected.device())?;
    if u128::from(metadata.ino()) != expected.inode() {
        return Err(StoreFailure::Unauthorized);
    }
    Ok(metadata.len())
}

pub(crate) fn reopen_directory(parent: &File) -> Result<File> {
    directory(parent, OsStr::new("."))
}

pub(crate) fn directory(parent: &File, name: &OsStr) -> Result<File> {
    openat(
        parent,
        name,
        ANCHOR | OFlags::RDONLY | OFlags::DIRECTORY,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(failure)
}

pub(crate) fn create_directory(parent: &File, name: impl AsRef<OsStr>) -> Result<()> {
    mkdirat(parent, name.as_ref(), Mode::RWXU).map_err(failure)?;
    sync_directory(parent)
}

pub(crate) fn create_file(parent: &File, name: &str) -> Result<File> {
    let flags = ANCHOR | OFlags::CREATE | OFlags::EXCL | OFlags::RDWR;
    let file = openat(parent, name, flags, Mode::RUSR | Mode::WUSR)
        .map(File::from)
        .map_err(failure)?;
    check_private(&file, identity(parent)?.device())?;
    Ok(file)
}

pub(crate) fn entry_exists(parent: &File, name: &str) -> Result<bool> {
    match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(error) => Err(failure(error)),
    }
}

pub(crate) fn open_file(parent: &File, name: &str, mode: OpenMode) -> Result<File> {
    let info = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(failure)?;
    if FileType::from_raw_mode(info.st_mode) != FileType::RegularFile || info.st_nlink != 1 {
        return Err(StoreFailure::Unauthorized);
    }
    // Linux applies O_APPEND even to pwrite. Positional handles must never
    // carry it, including when serving a legacy append.
    let access = match mode {
        OpenMode::Read | OpenMode::Audit => OFlags::RDONLY,
        OpenMode::Positioned => OFlags::RDWR,
        OpenMode::Append => OFlags::WRONLY | OFlags::APPEND,
    };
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
    check_private(&file, identity(parent)?.device())?;
    Ok(file)
}

pub(crate) fn sync_directory(directory: &File) -> Result<()> {
    sync_file(directory)
}

pub(crate) fn sync_file(file: &File) -> Result<()> {
    file.sync_all().map_err(|_| StoreFailure::Unavailable)
}

pub(crate) fn lock_lease(lease: &File, mode: LeaseMode) -> Result<()> {
    match mode {
        LeaseMode::Shared => lease.try_lock_shared(),
        LeaseMode::Exclusive => lease.try_lock(),
    }
    .map_err(lock_error)
}

// Unix grants writer exclusion on the pinned directory. The group lease
// independently holds off drain for both readers and writers.
pub(crate) fn lock_writer(directory: &File, _lease: &File, mode: LeaseMode) -> Result<()> {
    lock_lease(directory, mode)
}

pub(crate) fn lock_member(file: &File) -> Result<()> {
    file.try_lock_shared().map_err(lock_error)
}

fn lock_error(error: std::fs::TryLockError) -> StoreFailure {
    match error {
        std::fs::TryLockError::WouldBlock => StoreFailure::Busy,
        std::fs::TryLockError::Error(_) => StoreFailure::Unavailable,
    }
}
