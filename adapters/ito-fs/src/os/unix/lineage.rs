//! Ancestor locks and an exclusive registration lock serialize overlapping
//! roots. Unrelated siblings can register concurrently. Never lock filesystem /.

use std::{
    ffi::OsString,
    fs::{File, TryLockError},
    path::{Component, Path, PathBuf},
};

use ito_ports::store::StoreFailure;
pub(crate) use ito_volume_sys::VolumeId;
use rustix::fs::{AtFlags, Dir, Stat, fstat, statat};

use super::{create_directory, directory, entry_exists, failure, lock_error, reopen_directory};
use crate::{Result, os::Registration};

const MAX_DIRECTORIES: usize = 128;

pub(crate) fn volume_id(root: &File) -> Result<VolumeId> {
    ito_volume_sys::volume_id(root).map_err(|_| StoreFailure::Unavailable)
}

// Each lineage owns the root and up to 128 parents. Dropping it releases all
// shared ancestor locks, independently of the host's registration lock.
pub(crate) struct Lineage {
    // Names are interpreted only relative to the corresponding pinned parent.
    // Each also keeps the status of the directory it named when pinned. A
    // descriptor keeps its device and inode, so only the lookup can change.
    path: Vec<(File, OsString, Stat)>,
    root: File,
}

pub(crate) fn open_lineage(path: &Path, marker: &str) -> Result<Lineage> {
    traverse(path, marker, false)
}

pub(crate) fn create_lineage(path: &Path, marker: &str) -> Result<Lineage> {
    traverse(path, marker, true)
}

fn traverse(path: &Path, marker: &str, create: bool) -> Result<Lineage> {
    let mut chain = Vec::new();
    let mut parent = File::open("/").map_err(|_| StoreFailure::Unavailable)?;
    let path = system_path(path);
    let mut components = path.components();
    if components.next() != Some(Component::RootDir) {
        return Err(StoreFailure::Unauthorized);
    }
    let mut names = components.peekable();
    while let Some(component) = names.next() {
        let Component::Normal(name) = component else {
            return Err(StoreFailure::Unauthorized);
        };
        if chain.len() >= MAX_DIRECTORIES {
            return Err(StoreFailure::OutOfRange);
        }
        let last = names.peek().is_none();
        if last && create {
            create_directory(&parent, name)?;
        }
        let child = directory(&parent, name)?;
        let pinned = fstat(&child).map_err(failure)?;
        if !last {
            child.try_lock_shared().map_err(lock_error)?;
            if entry_exists(&child, marker)? {
                return Err(StoreFailure::Unauthorized);
            }
        }
        chain.push((parent, name.to_owned(), pinned));
        parent = child;
    }
    if chain.is_empty() {
        return Err(StoreFailure::Unauthorized);
    }
    Ok(Lineage {
        path: chain,
        root: parent,
    })
}

pub(crate) fn registration(lineage: &Lineage) -> Result<Registration> {
    // Give only the host a distinct lock to release across a concurrent fork.
    // Surviving readers and writers keep their original lineage and leases.
    let registration =
        Registration::acquire(reopen_directory(&lineage.root)?).map_err(lock_error)?;
    // Some filesystems accept advisory lock requests without enforcing
    // them. A second, independent open must actually conflict.
    match lineage.root.try_lock_shared() {
        Err(TryLockError::WouldBlock) => Ok(registration),
        Ok(()) | Err(TryLockError::Error(_)) => Err(StoreFailure::Unavailable),
    }
}

// Each name must still resolve to its pinned directory without following
// a link. A link, a replacement or a moved ancestor names another object.
pub(crate) fn verified_root(lineage: &Lineage) -> Result<&File> {
    for (parent, name, pinned) in &lineage.path {
        let current = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(failure)?;
        if (current.st_dev, current.st_ino) != (pinned.st_dev, pinned.st_ino) {
            return Err(StoreFailure::Unauthorized);
        }
    }
    Ok(&lineage.root)
}

pub(crate) fn check_empty(root: &File) -> Result<()> {
    for entry in Dir::read_from(root).map_err(failure)? {
        if !matches!(entry.map_err(failure)?.file_name().to_bytes(), b"." | b"..") {
            return Err(StoreFailure::Unauthorized);
        }
    }
    Ok(())
}

// macOS exposes its standard temporary directories via system aliases.
// Only rewrite these fixed prefixes. Never canonicalize user-controlled links.
#[cfg(target_os = "macos")]
fn system_path(path: &Path) -> PathBuf {
    for (alias, destination) in [("/tmp", "/private/tmp"), ("/var", "/private/var")] {
        if let Ok(tail) = path.strip_prefix(alias) {
            return Path::new(destination).join(tail);
        }
    }
    path.to_owned()
}

#[cfg(not(target_os = "macos"))]
fn system_path(path: &Path) -> PathBuf {
    path.to_owned()
}
