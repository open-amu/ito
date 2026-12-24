//! Ancestor locks and an exclusive registration lock serialize overlapping
//! roots. Unrelated siblings can register concurrently. Never lock filesystem /.

use std::{
    ffi::{OsStr, OsString},
    fs::{File, TryLockError},
    path::{Component, Path, PathBuf},
};

use ito_ports::store::StoreFailure;
use rustix::fs::{AtFlags, Stat, fstat, statat};

use super::owner;
use crate::{
    Result,
    object::{directory, entry_exists, failure, lock_error},
};

const MAX_DIRECTORIES: usize = 128;

pub(super) struct Lineage {
    // Names are interpreted only relative to the corresponding pinned parent.
    // Each also keeps the status of the directory it named when pinned. A
    // descriptor keeps its device and inode, so only the lookup can change.
    path: Vec<(File, OsString, Stat)>,
    root: File,
}

impl Lineage {
    pub(super) fn open(path: &Path) -> Result<Self> {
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
            let child = directory(&parent, name)?;
            let pinned = fstat(&child).map_err(failure)?;
            if names.peek().is_some() {
                child.try_lock_shared().map_err(lock_error)?;
                if entry_exists(&child, owner::MARKER)? {
                    return Err(StoreFailure::Unauthorized);
                }
            }
            chain.push((parent, name.to_owned(), pinned));
            parent = child;
        }
        if chain.is_empty() {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(Self {
            path: chain,
            root: parent,
        })
    }

    pub(super) fn registration(&self) -> Result<File> {
        // Open a distinct file description. Cloning self.root would retain
        // the registration lock in surviving readers and writers.
        let file = directory(&self.root, OsStr::new("."))?;
        file.try_lock().map_err(lock_error)?;
        // Some filesystems accept advisory lock requests without enforcing
        // them. A second, independent open must actually conflict.
        match self.root.try_lock_shared() {
            Err(TryLockError::WouldBlock) => Ok(file),
            Ok(()) | Err(TryLockError::Error(_)) => Err(StoreFailure::Unavailable),
        }
    }

    // Each name must still resolve to its pinned directory without following
    // a link. A link, a replacement or a moved ancestor names another object.
    pub(super) fn verified_root(&self) -> Result<&File> {
        for (parent, name, pinned) in &self.path {
            let current = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(failure)?;
            if (current.st_dev, current.st_ino) != (pinned.st_dev, pinned.st_ino) {
                return Err(StoreFailure::Unauthorized);
            }
        }
        Ok(&self.root)
    }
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
