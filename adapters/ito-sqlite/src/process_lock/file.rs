//! A copied lock file cannot carry its predecessor's coverage. Acquire it
//! under the database lock before reading or replacing the database itself.

#[cfg(unix)]
mod stamp;
#[cfg(all(test, unix))]
mod tests;

use super::{Authority, Owner, ProcessLock, Store, survey::Prior};
use crate::{Result, SqliteStore, StoreError};
use std::{
    fs::{File, TryLockError},
    io::ErrorKind,
    path::Path,
    process,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

// Keep the same path budget as the Windows profile lock.
const SUFFIX: &str = ".ito-life";

/// Temporary owner while opening the database. On an error no backend
/// may have registered yet, so ordinary descriptor close is sufficient.
pub(crate) struct Reservation {
    file: Option<File>,
    retain: AtomicBool,
    #[cfg(unix)]
    sidecar: std::path::PathBuf,
    #[cfg(unix)]
    stamp: Option<stamp::Stamp>,
    #[cfg(windows)]
    directory: Option<crate::open::Directory>,
}

pub(crate) fn reserve(path: &Path, managed: bool) -> Result<Option<Reservation>> {
    let mut name = path.as_os_str().to_owned();
    name.push(SUFFIX);
    let name = Path::new(&name);
    let present = match name.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => true,
        Ok(_) => return Err(StoreError::Configuration),
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if !present && !managed {
        return Ok(None);
    }
    #[cfg(windows)]
    let (file, directory) = crate::open::sidecar_lock(path, SUFFIX)?;
    #[cfg(not(windows))]
    let file = {
        let mut options = File::options();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .read(true)
            .write(true)
            .create_new(!present)
            .open(name)?
    };
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => StoreError::Busy,
        TryLockError::Error(error) => StoreError::Io(error),
    })?;
    #[cfg(unix)]
    stamp::check_file(name, &file)?;
    Ok(Some(Reservation {
        file: Some(file),
        retain: AtomicBool::new(false),
        #[cfg(unix)]
        sidecar: name.into(),
        #[cfg(unix)]
        stamp: None,
        #[cfg(windows)]
        directory: Some(directory),
    }))
}

impl Reservation {
    fn descriptor(&self) -> Result<&File> {
        self.file.as_ref().ok_or(StoreError::Closed)
    }

    // A concurrent registration check can outlive the owning guard.
    // Keep the descriptor only, even when the last Arc belongs to that check.
    pub(super) fn retain_until_exit(&self) {
        self.retain.store(true, Ordering::Release);
    }

    pub(crate) fn activate(
        mut self,
        path: &Path,
        store: &mut SqliteStore,
        managed: bool,
        fresh: bool,
    ) -> Result<Option<ProcessLock>> {
        // An ordinary host can attach out-of-process writers. Even a later
        // managed opener must not certify any of those executions.
        if !managed {
            self.invalidate()?;
            return Ok(None);
        }
        let prior = self.prior(path, store, fresh)?;
        let lock = ProcessLock {
            history: store.history(),
            owner_pid: process::id(),
            held: Arc::new(Mutex::new(Some(Owner {
                file: Arc::new(self),
                active: Vec::new(),
                registered: false,
                prior,
                store: Store::Open,
            }))),
        };
        store.process = Some(Authority::new(&lock));
        Ok(Some(lock))
    }

    fn prior(&mut self, _path: &Path, _store: &SqliteStore, _fresh: bool) -> Result<Prior> {
        #[cfg(unix)]
        if ProcessLock::is_supported() {
            let physical =
                stamp::identities(_path, self.descriptor()?, std::fs::Metadata::created)?;
            return self.load_prior(_path, _store, _fresh, physical);
        }
        self.invalidate()?;
        Ok(Prior::default())
    }

    #[cfg(unix)]
    fn load_prior(
        &mut self,
        path: &Path,
        store: &SqliteStore,
        fresh: bool,
        physical: Option<stamp::Identities>,
    ) -> Result<Prior> {
        stamp::check_file(&self.sidecar, self.descriptor()?)?;
        if let Some(physical) = physical {
            let file = self.file.as_mut().ok_or(StoreError::Closed)?;
            let stamp = stamp::Stamp::open(path, file, store, fresh, physical)?;
            let prior = Prior::load(store, stamp.floor())?;
            self.stamp = Some(stamp);
            return Ok(prior);
        }
        self.invalidate()?;
        Ok(Prior::default())
    }

    pub(super) fn check(&self) -> Result<()> {
        #[cfg(unix)]
        stamp::check_file(&self.sidecar, self.descriptor()?)?;
        #[cfg(unix)]
        if let Some(stamp) = &self.stamp {
            stamp.check(self.descriptor()?)?;
        } else if self.descriptor()?.metadata()?.len() != 0 {
            return Err(StoreError::Unauthorized);
        }
        Ok(())
    }

    pub(super) fn invalidate(&self) -> Result<()> {
        let file = self.descriptor()?;
        file.set_len(0)?;
        file.sync_all()?;
        Ok(())
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.retain.load(Ordering::Acquire) {
            if let Some(file) = self.file.take() {
                std::mem::forget(file);
            }
            #[cfg(windows)]
            if let Some(directory) = self.directory.take() {
                directory.retain_until_exit();
            }
        }
    }
}
