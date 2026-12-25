//! Choose one file backend at compile time. Callers specify intent, never OS flags.

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use unix::{
    GROUP_FORMAT, INODE_BYTES, Lineage, PinnedFile, ROOT_FORMAT, VolumeId, append, append_inode,
    check_empty, check_identity, check_private, check_stamp_support, create_directory, create_file,
    create_stamp, directory, entry_exists, identity, lock_lease, lock_member, lock_writer,
    open_file, open_lineage, pin_file, pinned_length, read, read_at, read_record, read_stamp,
    record_length, registration, reopen_directory, sync_directory, sync_file, sync_writer,
    verified_root, volume_id, write_at, write_record, written,
};

pub(crate) enum OpenMode {
    Read,
    Append,
    Positioned,
}

pub(crate) enum LeaseMode {
    Shared,
    Exclusive,
}

pub(crate) enum StampKind {
    Root,
    Artifact,
}
