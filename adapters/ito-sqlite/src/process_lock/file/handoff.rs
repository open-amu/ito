//! A dead owner's inherited descriptor must still exclude another writer.
//! Only a completed handoff can release an alias held during fork.

use super::Reservation;
use std::{
    fs::{File, TryLockError},
    sync::PoisonError,
};

#[cfg(unix)]
pub(super) use ito_volume_sys::HostLock as LockedFile;
#[cfg(windows)]
pub(super) type LockedFile = File;

pub(super) fn acquire(file: File) -> std::result::Result<LockedFile, TryLockError> {
    #[cfg(unix)]
    return LockedFile::acquire(file);
    #[cfg(windows)]
    {
        file.try_lock()?;
        Ok(file)
    }
}

pub(super) enum Disposition {
    Handoff,
    Active,
    Retain,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let Some(file) = self.file.take() else {
            return;
        };
        match self
            .on_drop
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
        {
            Disposition::Handoff => drop(file),
            Disposition::Active => {
                #[cfg(unix)]
                file.close_without_unlock();
                #[cfg(windows)]
                drop(file);
            }
            Disposition::Retain => {
                std::mem::forget(file);
                #[cfg(windows)]
                if let Some(directory) = self.directory.take() {
                    directory.retain_until_exit();
                }
            }
        }
    }
}
