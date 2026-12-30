//! Keep the private parent pinned through the rename and directory flush.
//! A published backup survives even if the last flush fails.

use std::{fs::File, io, path::Path};

use ito_winfs_sys::{self as sys, open};
use rusqlite::Connection;
use tempfile::{Builder, TempPath};

use super::copy;
use crate::open::file::windows::{Directory, check_names, storage_error};
use crate::{OpenMode, Result, StoreError};

pub(super) fn publish(
    db: &Connection,
    path: &Path,
    restore: Option<OpenMode>,
    preserve: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let directory = Directory::open(path)?;
    // Restore already holds the destination profile lock. A standalone
    // backup chooses its own parent and must admit it before staging.
    if restore.is_none() {
        open::check_local_directory(&directory.parent).map_err(storage_error)?;
        directory.check_vacant(path).map_err(storage_error)?;
    }
    let flush = open::flush_handle(&directory.parent).map_err(storage_error)?;
    let staging = stage(db, &directory, path, restore)?;
    preserve()?;
    // A competing backup or one of its journals may have appeared during the copy.
    directory.check_vacant(path).map_err(storage_error)?;
    install(staging, path, &flush)
}

fn stage(
    db: &Connection,
    directory: &Directory,
    destination: &Path,
    restore: Option<OpenMode>,
) -> Result<TempPath> {
    let parent = destination.parent().ok_or(StoreError::Configuration)?;
    let name = destination.file_name().ok_or(StoreError::Configuration)?;
    // Keep staging and its sidecars distinct from the requested name even
    // if the random part happens to match. Use a single 8.3 component.
    let prefix = if name.as_encoded_bytes().starts_with(b"_") {
        "-"
    } else {
        "_"
    };
    let (file, path) = Builder::new()
        .prefix(prefix)
        .rand_bytes(7)
        .make_in(parent, |candidate| reserve(directory, candidate))
        .map_err(|error| match error.kind() {
            // Exhausting random names is not a collision at the destination.
            io::ErrorKind::AlreadyExists => StoreError::Busy,
            _ => storage_error(error),
        })?
        .into_parts();
    // The handle denies delete sharing. Drop it before TempPath attempts
    // cleanup on any error, and before renaming on success.
    {
        let handle = file;
        sys::check_protected(&handle).map_err(storage_error)?;
        copy(db, &path, restore)?;
        handle.sync_all().map_err(storage_error)?;
    }
    Ok(path)
}

fn reserve(directory: &Directory, path: &Path) -> io::Result<File> {
    check_names(path)?;
    directory.check_vacant(path)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    open::child(&directory.parent, name, open::Kind::CreateFile)
}

fn install(mut staging: TempPath, destination: &Path, flush: &File) -> Result<()> {
    sys::move_write_through(&staging, destination).map_err(storage_error)?;
    // The staging name can now belong to another writer.
    staging.disable_cleanup(true);
    sys::flush_directory(flush).map_err(|_| StoreError::OutcomeUnknown)
}

#[cfg(test)]
mod tests;
