//! Resolve a single component from a pinned directory. Check the actual
//! volume, ACL and link count on each object before returning it.

use std::{ffi::OsStr, fs::File, io};

use ito_ports::{files::FileKind, store::StoreFailure};
pub(crate) use ito_volume_sys::VolumeId;
use ito_winfs_sys::{
    Failure, classify, flush_directory, handles,
    open::{self, Kind, Stream},
};

use super::{LeaseMode, OpenMode, StampKind};
use crate::{Result, object::Object};

mod lineage;
mod locks;
mod paths;
#[cfg(test)]
mod tests;
mod transfer;

pub(crate) use lineage::{
    Lineage, create_lineage, entries, open_lineage, register_lineage, registration, verified_root,
};
pub(crate) use locks::{lock_lease, lock_member, lock_writer};
pub(crate) use transfer::{
    PinnedFile, append, pin_file, pinned_length, read, read_at, read_record, record_length,
    sync_writer, write_at, write_record, written,
};

pub(crate) const ROOT_FORMAT: &[u8] = b"ito-root-win-v1";
pub(crate) const GROUP_FORMAT: &[u8] = b"ito-group-win-v1";
pub(crate) const INODE_BYTES: usize = size_of::<u128>();

pub(crate) fn failure(error: io::Error) -> StoreFailure {
    match classify(&error) {
        Failure::Busy => StoreFailure::Busy,
        Failure::Unauthorized => StoreFailure::Unauthorized,
        Failure::OutOfRange => StoreFailure::OutOfRange,
        Failure::Full => StoreFailure::Full,
        Failure::Unavailable => StoreFailure::Unavailable,
    }
}

pub(crate) fn volume_id(root: &File) -> Result<VolumeId> {
    ito_volume_sys::volume_id(root).map_err(failure)
}

pub(crate) fn identity(file: &File) -> Result<Object> {
    let (volume, id) = handles::identity(file).map_err(failure)?;
    Ok(Object::new(volume, id))
}

// A case-insensitive lookup or a short name can point at a different
// spelling. Recheck this component under the original parent before use.
pub(crate) fn stored_name(file: &File) -> Result<std::ffi::OsString> {
    handles::normalized_name(file).map_err(failure)
}

pub(crate) fn append_inode(bytes: &mut Vec<u8>, object: Object) -> Result<()> {
    bytes.extend(object.inode().to_be_bytes());
    Ok(())
}

fn validate(file: &File) -> Result<u64> {
    let metadata = file.metadata().map_err(failure)?;
    handles::check_kind(file, metadata.is_dir()).map_err(failure)?;
    ito_winfs_sys::check_private(file).map_err(failure)?;
    Ok(metadata.len())
}

pub(crate) fn check_private(file: &File, device: u64) -> Result<()> {
    if identity(file)?.device() != device {
        return Err(StoreFailure::Unauthorized);
    }
    validate(file).map(drop)
}

fn verified_length(file: &File, expected: Object) -> Result<u64> {
    if identity(file)? != expected {
        return Err(StoreFailure::Unauthorized);
    }
    validate(file)
}

pub(crate) fn check_identity(file: &File, expected: Object) -> Result<()> {
    verified_length(file, expected).map(drop)
}

pub(crate) fn reopen_directory(parent: &File) -> Result<File> {
    // Traversal never enumerates or moves the directory cursor.
    parent.try_clone().map_err(failure)
}

pub(crate) fn directory(parent: &File, name: &OsStr) -> Result<File> {
    open::child(parent, name, Kind::Directory).map_err(failure)
}

fn create_child(parent: &File, name: &OsStr, kind: Kind) -> Result<File> {
    let directory = open::child(parent, name, kind).map_err(failure)?;
    check_private(&directory, identity(parent)?.device())?;
    sync_directory(parent)?;
    Ok(directory)
}

pub(crate) fn create_directory(parent: &File, name: &str) -> Result<File> {
    create_child(parent, name.as_ref(), Kind::CreateDirectory)
}

pub(crate) fn create_hidden_directory(parent: &File, name: &str) -> Result<File> {
    create_child(parent, name.as_ref(), Kind::CreateHiddenDirectory)
}

pub(crate) fn create_file(parent: &File, name: &str) -> Result<File> {
    checked_file(parent, name, Kind::CreateFile)
}

pub(crate) fn create_hidden_file(parent: &File, name: &str) -> Result<File> {
    checked_file(parent, name, Kind::CreateHiddenFile)
}

pub(crate) fn create_artifact(parent: &File, name: &str, kind: FileKind) -> Result<File> {
    match kind {
        FileKind::Payload | FileKind::Boundary => {
            let file = open::create_sparse_child(parent, name.as_ref()).map_err(failure)?;
            check_private(&file, identity(parent)?.device())?;
            Ok(file)
        }
        FileKind::Temporary | FileKind::Control | FileKind::Hidden => create_file(parent, name),
    }
}

pub(crate) fn entry_exists(parent: &File, name: &str) -> Result<bool> {
    open::entry_exists(parent, name.as_ref()).map_err(failure)
}

pub(crate) fn open_file(parent: &File, name: &str, mode: OpenMode) -> Result<File> {
    let kind = match mode {
        OpenMode::Read => Kind::Read,
        OpenMode::Audit => Kind::Audit,
        OpenMode::Append => Kind::Append,
        OpenMode::Positioned => Kind::Positioned,
        OpenMode::Writeback => Kind::Writeback,
    };
    checked_file(parent, name, kind)
}

fn checked_file(parent: &File, name: &str, kind: Kind) -> Result<File> {
    let file = open::child(parent, name.as_ref(), kind).map_err(failure)?;
    check_private(&file, identity(parent)?.device())?;
    Ok(file)
}

pub(crate) fn check_empty(directory: &File) -> Result<()> {
    if !open::is_empty(directory).map_err(failure)? {
        return Err(StoreFailure::Unauthorized);
    }
    Ok(())
}

pub(crate) fn sync_directory(directory: &File) -> Result<()> {
    let handle = open::flush_handle(directory).map_err(|_| StoreFailure::Unavailable)?;
    flush_directory(&handle).map_err(|_| StoreFailure::Unavailable)
}

pub(crate) fn sync_file(file: &File) -> Result<()> {
    file.sync_all().map_err(|_| StoreFailure::Unavailable)
}

fn stream(kind: StampKind) -> Stream {
    match kind {
        StampKind::Root => Stream::Root,
        StampKind::Artifact => Stream::Artifact,
    }
}

pub(crate) fn check_stamp_absent(file: &File, kind: StampKind) -> Result<()> {
    open::check_stream_absent(file, stream(kind)).map_err(failure)
}

pub(crate) fn create_stamp(file: &File, kind: StampKind, bytes: &[u8]) -> Result<()> {
    open::create_stream(file, stream(kind), bytes).map_err(failure)
}

pub(crate) fn read_stamp(file: &File, kind: StampKind, bytes: &mut [u8]) -> Result<()> {
    open::read_stream(file, stream(kind), bytes).map_err(stamp_error)
}

// Only a missing stream or a different length proves a mismatch.
fn stamp_error(error: io::Error) -> StoreFailure {
    // Match open::check_stream_absent. NotFound includes a lost path.
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    match (error.raw_os_error(), error.kind()) {
        (Some(ERROR_FILE_NOT_FOUND), _)
        | (None, io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData) => {
            StoreFailure::Unauthorized
        }
        _ => match failure(error) {
            StoreFailure::Unauthorized => StoreFailure::Unavailable,
            failure => failure,
        },
    }
}
