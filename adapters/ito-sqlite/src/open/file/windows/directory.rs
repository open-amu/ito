//! Keep every component stable while the SQLite VFS reopens paths by name.

use std::{
    fs::File,
    io,
    path::{Component, Path, Prefix},
};

use ito_winfs_sys::{
    check_ntfs, check_private_parent,
    open::{self, Kind},
};

use super::{SIDECARS, check_names, storage_error};
use crate::{Result, StoreError};

/// The profile lock or publisher holds the parent and at most 128
/// ancestors without delete sharing. Drop releases them on failure,
/// after both connections close or after the backup directory flush.
pub(crate) struct Directory {
    pub(in crate::open) parent: File,
    ancestors: Vec<File>,
}

#[cfg(test)]
thread_local! {
    static WALKS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};
}

impl Directory {
    #[cfg(test)]
    pub(crate) fn walks() -> usize {
        WALKS.get()
    }

    /// Abandonment pins the sidecar's lineage until process exit. Leave
    /// the handles with the kernel while freeing the ancestor vector.
    pub(crate) fn retain_until_exit(self) {
        std::mem::forget(self.parent);
        for file in self.ancestors {
            std::mem::forget(file);
        }
    }

    /// Pin the containing directory of a database or backup. Reject an
    /// untrusted destination before any lock or journal can be created.
    pub(crate) fn open(path: &Path) -> Result<Self> {
        #[cfg(test)]
        WALKS.set(WALKS.get() + 1);
        check_names(path).map_err(storage_error)?;
        let mut parts = path.parent().ok_or(StoreError::Configuration)?.components();
        let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) =
            (parts.next(), parts.next())
        else {
            return Err(StoreError::Configuration);
        };
        let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
            return Err(StoreError::Configuration);
        };
        let mut parent = open::volume_root(drive).map_err(storage_error)?;
        let mut ancestors = Vec::new();
        for part in parts {
            let Component::Normal(name) = part else {
                return Err(StoreError::Configuration);
            };
            if ancestors.len() == 128 {
                return Err(StoreError::OutOfRange);
            }
            let next = open::child(&parent, name, Kind::Directory).map_err(storage_error)?;
            ancestors.push(parent);
            parent = next;
        }
        check_ntfs(&parent).map_err(|_| StoreError::Configuration)?;
        // SQLite supplies its own security descriptors for neither the
        // WAL nor the shared memory file. Check file inheritance too.
        check_private_parent(&parent).map_err(|_| StoreError::Configuration)?;
        Ok(Self { parent, ancestors })
    }

    // The reservation holds this parent and every ancestor without
    // delete sharing. Resolve a single member again under that same pin.
    pub(crate) fn read_member(&self, name: &std::ffi::OsStr) -> Result<File> {
        check_private_parent(&self.parent).map_err(|_| StoreError::Configuration)?;
        super::existing(&self.parent, name, Kind::Read)
    }

    pub(crate) fn flush_handle(&self) -> io::Result<File> {
        open::flush_handle(&self.parent)
    }

    /// Refuse even an abandoned journal. This probe cannot reserve the
    /// name, so the later create or rename must still be exclusive.
    pub(in crate::open) fn check_vacant(&self, path: &Path) -> io::Result<()> {
        let leaf = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        for suffix in std::iter::once("").chain(SIDECARS) {
            let mut name = leaf.to_owned();
            name.push(suffix);
            if open::entry_exists(&self.parent, &name)? {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
        }
        Ok(())
    }
}
