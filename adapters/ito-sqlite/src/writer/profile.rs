//! A successful lock has one process owner, even if a concurrently
//! starting child temporarily inherits the same open file description.

#[cfg(test)]
mod tests;

use std::{
    fs::{File, TryLockError},
    path::Path,
    process,
};

use crate::{Result, StoreError};

/// The profile keeps this guard until all SQLite connections have closed.
/// An unsuccessful acquisition never owns an unlock operation.
pub(crate) struct ProfileLock {
    file: File,
    owner_pid: u32,
    #[cfg(windows)]
    _directory: crate::open::Directory,
}

/// The sidecar must remain in place after unlock. Unlinking it would allow
/// another process to take a lock on a different inode during handoff.
pub(crate) fn lock(path: &Path) -> Result<ProfileLock> {
    #[cfg(windows)]
    let (file, directory) = crate::open::profile_lock(path)?;
    #[cfg(not(windows))]
    let file = {
        let mut name = path.as_os_str().to_owned();
        name.push(".ito-lock");
        crate::open::lock_options(path)?
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(name)?
    };
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => StoreError::Busy,
        TryLockError::Error(error) => StoreError::Io(error),
    })?;
    Ok(ProfileLock {
        file,
        owner_pid: process::id(),
        #[cfg(windows)]
        _directory: directory,
    })
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        // A close alone can leave flock held across fork until the child
        // execs. Conversely, a child unlocking its inherited copy would
        // release the parent's lock. File drop remains the final fallback.
        if process::id() == self.owner_pid {
            let _ = self.file.unlock();
        }
    }
}
