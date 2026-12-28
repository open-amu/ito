//! Move the main file first on the way into the pending name and last
//! on the way out. A crash leaves a unique direction for the remaining moves.

use super::file;
use crate::{Result, StoreError};
use ito_ports::store::StoreEpoch;
use std::path::{Path, PathBuf};

pub(super) fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

pub(super) fn pending(path: &Path) -> PathBuf {
    sibling(path, ".ito-old")
}

pub(super) fn retained(path: &Path, store_epoch: StoreEpoch) -> PathBuf {
    sibling(path, &format!(".before-{}", store_epoch.get()))
}

pub(super) fn present(path: &Path) -> Result<bool> {
    match file::check_file(path) {
        Ok(()) => Ok(true),
        Err(StoreError::Missing) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn preserve(path: &Path) -> Result<()> {
    let previous = pending(path);
    file::check_vacant(&previous)?;
    rename(path, &previous)?;
    journals(path, &previous)
}

pub(super) fn resume(path: &Path) -> Result<()> {
    let previous = pending(path);
    if present(&previous)? {
        journals(path, &previous)?;
    }
    file::check_vacant(path)
}

// An interrupted final rename may have split the saved database across
// two names. Bring it back together before verifying its identity.
pub(super) fn reunite(path: &Path, store_epoch: StoreEpoch) -> Result<()> {
    let previous = pending(path);
    let destination = retained(path, store_epoch);
    if present(&destination)? {
        return Err(StoreError::AlreadyExists);
    }
    journals(&destination, &previous)
}

pub(super) fn finish(path: &Path, store_epoch: StoreEpoch) -> Result<()> {
    retain(path, &retained(path, store_epoch))
}

pub(super) fn retain(path: &Path, destination: &Path) -> Result<()> {
    let previous = pending(path);
    if present(&previous)? {
        journals(&previous, destination)?;
        rename(&previous, destination)?;
    }
    Ok(())
}

// The installed epoch is unreadable. Never guess which .before-* name
// owns a journal left behind by the interrupted publication.
pub(super) fn interrupted_name(path: &Path) -> Result<PathBuf> {
    let mut attempt = 1_u64;
    loop {
        let destination = sibling(&pending(path), &format!("-{attempt}"));
        match file::check_vacant(&destination) {
            Ok(()) => return Ok(destination),
            Err(StoreError::AlreadyExists) => {
                attempt = attempt.checked_add(1).ok_or(StoreError::OutOfRange)?;
            }
            Err(error) => return Err(error),
        }
    }
}

const JOURNALS: [&str; 3] = ["-wal", "-shm", "-journal"];

#[cfg(not(windows))]
pub(super) fn check_journals(path: &Path) -> Result<()> {
    for suffix in JOURNALS {
        present(&sibling(path, suffix))?;
    }
    Ok(())
}

fn journals(source: &Path, destination: &Path) -> Result<()> {
    for suffix in JOURNALS {
        let from = sibling(source, suffix);
        if present(&from)? {
            rename(&from, &sibling(destination, suffix))?;
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn rename(source: &Path, destination: &Path) -> Result<()> {
    // Never allow automatic cleanup to unlink the only copy on failure.
    let mut name = tempfile::TempPath::try_from_path(source)?;
    name.disable_cleanup(true);
    name.persist_noclobber(destination)
        .map_err(|error| match error.error.kind() {
            std::io::ErrorKind::AlreadyExists => StoreError::AlreadyExists,
            _ => StoreError::Io(error.error),
        })?;
    #[cfg(unix)]
    std::fs::File::open(source.parent().ok_or(StoreError::Configuration)?)
        .and_then(|parent| parent.sync_all())
        .map_err(|_| StoreError::OutcomeUnknown)?;
    Ok(())
}

#[cfg(windows)]
fn rename(source: &Path, destination: &Path) -> Result<()> {
    use file::windows::{Directory, storage_error};
    use ito_winfs_sys::{flush_directory, move_write_through, open};
    let directory = Directory::open(source)?;
    let flush = open::flush_handle(&directory.parent).map_err(storage_error)?;
    move_write_through(source, destination).map_err(storage_error)?;
    flush_directory(&flush).map_err(|_| StoreError::OutcomeUnknown)
}
