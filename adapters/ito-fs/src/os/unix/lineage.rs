//! Ancestor locks and an exclusive registration lock serialize overlapping
//! roots. Unrelated siblings can register concurrently. Never lock filesystem /.

#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::Component;
use std::{
    ffi::{OsStr, OsString},
    fs::{File, TryLockError},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use ito_ports::{files::MAX_PATH_BYTES, store::StoreFailure};
pub(crate) use ito_volume_sys::VolumeId;
use rustix::fs::{AtFlags, Dir, Mode, Stat, fstat, mkdirat, statat};

use super::{
    Errno, StampKind, check_identity, check_private, check_stamp_absent, directory, failure,
    identity, lock_error, reopen_directory, sync_directory,
};
use crate::{Result, os::Registration};

#[cfg(any(test, target_os = "ios", target_os = "android"))]
mod mobile;
#[cfg(any(target_os = "ios", target_os = "android"))]
use mobile::traverse;
#[cfg(test)]
mod tests;

const MAX_DIRECTORIES: usize = 128;
const SYSTEM: usize = if cfg!(target_vendor = "apple") {
    1024
} else {
    4096
};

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
    #[cfg(any(test, target_os = "ios", target_os = "android"))]
    app_parent: Option<PathBuf>,
}

impl Lineage {
    // Protect an external directory against concurrent root registration.
    pub(crate) fn share_parent(&self) -> Result<File> {
        let parent = reopen_directory(&self.root)?;
        parent.try_lock_shared().map_err(lock_error)?;
        Ok(parent)
    }

    // Pinned relative opens retain their original budget after a move.
    pub(crate) fn payload_units(&self) -> usize {
        MAX_PATH_BYTES
    }

    // An external player opens one absolute path. Count the pinned names
    // (including any expanded system prefix) and one slash per component.
    // PATH_MAX also includes the terminating NUL.
    pub(crate) fn payload_bytes(&self) -> usize {
        let available = SYSTEM - 2;
        #[cfg(any(test, target_os = "ios", target_os = "android"))]
        let available = available.saturating_sub(
            self.app_parent
                .as_ref()
                .map_or(0, |path| path.as_os_str().len()),
        );
        self.path
            .iter()
            .fold(available, |left, (_, name, _)| {
                left.saturating_sub(name.len()).saturating_sub(1)
            })
            .min(MAX_PATH_BYTES)
    }
}

pub(crate) fn open_lineage(path: &Path, marker: &str) -> Result<Lineage> {
    traverse(path, marker, directory)
}

pub(crate) fn create_lineage(path: &Path, marker: &str) -> Result<Lineage> {
    traverse(path, marker, |parent, name| create_directory(parent, name))
}

pub(crate) fn register_lineage(path: &Path, marker: &str) -> Result<Lineage> {
    traverse(path, marker, |parent, name| {
        if entry_exists(parent, name)? {
            directory(parent, name)
        } else {
            create_directory(parent, name)
        }
    })
}

// Keep the first pin across the blocking parent flush. A replacement
// during the flush must never receive a new stamp or a child.
pub(crate) fn create_directory(parent: &File, name: impl AsRef<OsStr>) -> Result<File> {
    let name = name.as_ref();
    mkdirat(parent, name, Mode::RWXU).map_err(failure)?;
    let created = directory(parent, name)?;
    check_private(&created, identity(parent)?.device())?;
    sync_directory(parent)?;
    check_identity(&directory(parent, name)?, identity(&created)?)?;
    check_empty(&created)?;
    check_stamp_absent(&created, StampKind::Root)?;
    check_stamp_absent(&created, StampKind::Artifact)?;
    Ok(created)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn traverse(
    path: &Path,
    marker: &str,
    open_leaf: impl Fn(&File, &OsStr) -> Result<File>,
) -> Result<Lineage> {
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
        let child = if last {
            open_leaf(&parent, name)?
        } else {
            directory(&parent, name)?
        };
        let pinned = fstat(&child).map_err(failure)?;
        if !last {
            child.try_lock_shared().map_err(lock_error)?;
            if entry_exists(&child, marker)? {
                return Err(StoreFailure::Unauthorized);
            }
            check_stamp_absent(&child, StampKind::Root)?;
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
        #[cfg(test)]
        app_parent: None,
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
    #[cfg(any(test, target_os = "ios", target_os = "android"))]
    if let Some(app_parent) = &lineage.app_parent {
        mobile::check_parent(lineage, app_parent)?;
    }
    for (parent, name, pinned) in &lineage.path {
        let current = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(failure)?;
        if (current.st_dev, current.st_ino) != (pinned.st_dev, pinned.st_ino) {
            return Err(StoreFailure::Unauthorized);
        }
    }
    Ok(&lineage.root)
}

pub(crate) fn entry_exists(parent: &File, name: impl AsRef<OsStr>) -> Result<bool> {
    match statat(parent, name.as_ref(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(error) => Err(failure(error)),
    }
}

pub(crate) fn check_empty(root: &File) -> Result<()> {
    entries(root, 1, |_, _| Err(StoreFailure::Unauthorized))
}

// Own one independent cursor until return, including visitor error or early
// stop. Never open a child. Enumeration supplies candidates, not ownership.
pub(crate) fn entries(
    parent: &File,
    limit: usize,
    mut visit: impl FnMut(&OsStr, u128) -> Result<bool>,
) -> Result<()> {
    if limit == 0 {
        return Ok(());
    }
    let dir = Dir::new(reopen_directory(parent)?).map_err(failure)?;
    let children = dir.filter(|item| match item {
        Ok(entry) => !matches!(entry.file_name().to_bytes(), b"." | b".."),
        Err(_) => true,
    });
    for item in children.take(limit) {
        let entry = item.map_err(failure)?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if visit(name, entry.ino().into())? {
            break;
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

#[cfg(target_os = "linux")]
fn system_path(path: &Path) -> PathBuf {
    path.to_owned()
}
