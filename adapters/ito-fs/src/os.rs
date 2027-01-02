//! Choose one file backend at compile time. Callers specify intent, never OS flags.

pub(crate) mod publish;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as backend;
#[cfg(windows)]
use windows as backend;

#[cfg(unix)]
pub(crate) type Registration = ito_volume_sys::HostLock;
#[cfg(unix)]
pub(crate) use unix::clone_or_create;
#[cfg(windows)]
pub(crate) type Registration = std::fs::File;

#[cfg(windows)]
pub(crate) use windows::failure as read_failure;
#[cfg(unix)]
pub(crate) fn read_failure(_: std::io::Error) -> ito_ports::store::StoreFailure {
    ito_ports::store::StoreFailure::Unavailable
}

// A positioned write may have transferred a prefix. Space pressure
// explains the interruption but cannot prove an unchanged file.
pub(crate) fn write_failure(error: std::io::Error) -> ito_ports::store::StoreFailure {
    use ito_ports::store::StoreFailure;
    use std::io::ErrorKind;

    let full = matches!(
        error.kind(),
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded
    );
    #[cfg(windows)]
    let full = full || windows::failure(error) == StoreFailure::Full;
    if full {
        StoreFailure::OutputFull
    } else {
        StoreFailure::OutcomeUnknown
    }
}

// Preparatory syncs may also run on the first write. A space error
// cannot prove that the output directory remained unchanged.
fn sync_failure(error: std::io::Error) -> ito_ports::store::StoreFailure {
    use ito_ports::store::StoreFailure;
    match write_failure(error) {
        StoreFailure::OutputFull => StoreFailure::OutputFull,
        _ => StoreFailure::Unavailable,
    }
}

pub(crate) use backend::{
    GROUP_FORMAT, INODE_BYTES, Lineage, PinnedFile, ROOT_FORMAT, VolumeId, append, append_inode,
    check_empty, check_identity, check_private, check_stamp_absent, create_directory, create_file,
    create_hidden_directory, create_hidden_file, create_lineage, create_stamp, directory, entries,
    entry_exists, identity, lock_lease, lock_member, lock_writer, open_file, open_lineage,
    pin_file, pinned_length, read, read_at, read_record, read_stamp, record_length,
    register_lineage, registration, reopen_directory, sync_directory, sync_file, sync_writer,
    verified_root, volume_id, write_at, write_record, written,
};

#[cfg(unix)]
pub(crate) fn create_artifact(
    parent: &std::fs::File,
    name: &str,
    _kind: ito_ports::files::FileKind,
) -> crate::Result<std::fs::File> {
    create_file(parent, name)
}

#[cfg(windows)]
pub(crate) use windows::{create_artifact, stored_name};

pub(crate) enum OpenMode {
    Read,
    Audit,
    Append,
    Positioned,
    #[cfg(windows)]
    Writeback,
}

pub(crate) enum LeaseMode {
    Shared,
    Exclusive,
}

pub(crate) enum StampKind {
    Root,
    Artifact,
}
