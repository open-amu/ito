//! Close-on-exec leaves a window where an unrelated child still holds a
//! reference. Only the acquiring process may explicitly end an exclusive lease.

use std::{
    fs::{File, TryLockError},
    process,
};

/// The host owns one descriptor until drop. Drop in the original process
/// unlocks the shared description before close. A forked copy can only
/// close its reference. Neither a crash nor a lost descriptor runs drop.
///
/// ```
/// use ito_volume_sys::HostLock;
/// fn handoff(guard: HostLock) { drop(guard); }
/// ```
/// ```compile_fail
/// use ito_volume_sys::HostLock;
/// fn forge(file: std::fs::File) -> HostLock {
///     HostLock { file, owner: Some(std::process::id()) }
/// }
/// ```
pub struct HostLock {
    file: File,
    owner: Option<u32>,
}

impl HostLock {
    /// Take an exclusive advisory lock now. After contention, reopen
    /// independently and try again. A failed attempt never unlocks.
    pub fn acquire(file: File) -> Result<Self, TryLockError> {
        file.try_lock()?;
        Ok(Self {
            file,
            owner: Some(process::id()),
        })
    }

    /// Borrow for identity checks and synchronization under this lock.
    pub fn file(&self) -> &File {
        &self.file
    }

    /// Close only this reference when handoff was never authorized.
    /// Any inherited descriptor keeps the lock until the last close.
    pub fn close_without_unlock(mut self) {
        self.owner = None;
    }
}

impl Drop for HostLock {
    fn drop(&mut self) {
        if self.owner == Some(process::id()) {
            let _ = self.file.unlock();
        }
    }
}

#[cfg(test)]
mod tests;
