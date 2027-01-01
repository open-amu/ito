//! The app keeps the sandbox path stable for the lifetime of the store.
//! Check its private directory before SQLite or either lock can acquire a name.

use crate::{Result, StoreError};
use rustix::{
    fs::{AtFlags, CWD, FileType, Mode, OFlags, Stat, fstat, open, statat},
    io::Errno,
    process::geteuid,
};
use std::{
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

const SYSTEM: usize = if cfg!(target_vendor = "apple") {
    1024
} else {
    4096
};

pub(super) fn is_active() -> bool {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    return true;
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    super::tests::MOBILE.get()
}

fn failure(error: Errno) -> StoreError {
    match error {
        Errno::ACCESS | Errno::PERM | Errno::LOOP | Errno::NOTDIR => StoreError::Unauthorized,
        Errno::NAMETOOLONG => StoreError::OutOfRange,
        _ => StoreError::Io(error.into()),
    }
}

fn private(info: &Stat) -> bool {
    info.st_uid == geteuid().as_raw() && info.st_mode & 0o022 == 0
}

pub(crate) fn local_path(path: &Path) -> Result<PathBuf> {
    let bytes = path.as_os_str().as_bytes();
    if bytes.len() >= SYSTEM {
        return Err(StoreError::OutOfRange);
    }
    let raw = bytes.strip_prefix(b"/").ok_or(StoreError::Unauthorized)?;
    if raw.contains(&0)
        || raw
            .split(|b| *b == b'/')
            .any(|part| matches!(part, b"" | b"." | b".."))
    {
        return Err(StoreError::Unauthorized);
    }
    let leaf = path.file_name().ok_or(StoreError::Unauthorized)?;
    let parent = path
        .parent()
        .filter(|p| p.file_name().is_some())
        .ok_or(StoreError::Unauthorized)?;
    let directory = open(
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(failure)?;
    let pinned = fstat(&directory).map_err(failure)?;
    if !private(&pinned) {
        return Err(StoreError::Unauthorized);
    }
    // A pre-existing sidecar could otherwise redirect or share a different
    // profile's lock or journal. Missing names are reserved by the caller.
    for suffix in ["", "-wal", "-shm", "-journal", ".ito-lock", ".ito-life"] {
        let mut name = leaf.to_owned();
        name.push(suffix);
        let member = match statat(&directory, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(info) => info,
            Err(Errno::NOENT) => continue,
            Err(error) => return Err(failure(error)),
        };
        if !private(&member)
            || member.st_dev != pinned.st_dev
            || member.st_nlink != 1
            || FileType::from_raw_mode(member.st_mode) != FileType::RegularFile
        {
            return Err(StoreError::Unauthorized);
        }
    }
    // Resolve system aliases only after the application parent was pinned.
    // SQLite must open the same parent even under its NOFOLLOW policy.
    let resolved = parent.canonicalize()?;
    let now = statat(CWD, &resolved, AtFlags::SYMLINK_NOFOLLOW).map_err(failure)?;
    if !private(&now) || (now.st_dev, now.st_ino) != (pinned.st_dev, pinned.st_ino) {
        return Err(StoreError::Unauthorized);
    }
    Ok(resolved.join(leaf))
}
