//! A copied lock file cannot carry its predecessor's coverage. Acquire it
//! under the database lock before reading or replacing the database itself.

mod handoff;
use handoff::{Disposition, LockedFile, acquire};
#[cfg(unix)]
mod identity;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as identity;
mod record;
mod stamp;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::cut;

use super::{Authority, Owner, ProcessLock, Store, survey::Prior};
use crate::{Result, SqliteStore, StoreError};
use std::{
    fs::{File, TryLockError},
    io::ErrorKind,
    path::Path,
    process,
    sync::{Arc, Mutex, PoisonError},
};

// Keep the same path budget as the Windows profile lock.
const SUFFIX: &str = ".ito-life";

/// Only an unused reservation or a confirmed release permits a handoff.
/// The last outstanding check owns the descriptor until it returns.
pub(crate) struct Reservation {
    file: Option<LockedFile>,
    on_drop: Mutex<Disposition>,
    sidecar: std::path::PathBuf,
    previous: Option<record::Record>,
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
    let file = acquire(file).map_err(|error| match error {
        TryLockError::WouldBlock => StoreError::Busy,
        TryLockError::Error(error) => StoreError::Io(error),
    })?;
    let mut reservation = Reservation {
        file: Some(file),
        on_drop: Mutex::new(Disposition::Handoff),
        sidecar: name.into(),
        previous: None,
        stamp: None,
        #[cfg(windows)]
        directory: Some(directory),
    };
    // Inspect even for restore and ordinary opens. Neither may mutate
    // the current profile or erase evidence while its owner is alive.
    let file = reservation.descriptor()?;
    identity::check_file(name, file)?;
    reservation.previous = record::Record::previous(file)?;
    Ok(Some(reservation))
}

impl Reservation {
    fn descriptor(&self) -> Result<&File> {
        let file = self.file.as_ref().ok_or(StoreError::Closed)?;
        #[cfg(unix)]
        let file = file.file();
        Ok(file)
    }

    // A concurrent registration check can outlive the owning guard.
    // Keep the descriptor only, even when the last Arc belongs to that check.
    pub(super) fn retain_until_exit(&self) {
        *self.on_drop.lock().unwrap_or_else(PoisonError::into_inner) = Disposition::Retain;
    }

    pub(crate) fn activate(
        mut self,
        path: &Path,
        store: &mut SqliteStore,
        managed: bool,
    ) -> Result<Option<ProcessLock>> {
        // An ordinary host can attach out-of-process writers. Even a later
        // managed opener must not certify any of those executions.
        if !managed {
            self.invalidate()?;
            return Ok(None);
        }
        let prior = self.prior(path, store)?;
        *self
            .on_drop
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = Disposition::Active;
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

    fn prior(&mut self, path: &Path, store: &SqliteStore) -> Result<Prior> {
        if ProcessLock::is_supported()
            && let Some(owner) = ito_process_sys::ProcessIdentity::current()
        {
            identity::check_file(&self.sidecar, self.descriptor()?)?;
            let previous = self.previous.take();
            let (stamp, prior) = stamp::Stamp::install(path, self, store, previous, owner)?;
            self.stamp = Some(stamp);
            return Ok(prior);
        }
        store.writer.transact(super::clear)?;
        self.invalidate()?;
        Ok(Prior::default())
    }

    pub(super) fn release(&self) -> Result<()> {
        self.check()?;
        if let Some(stamp) = &self.stamp {
            stamp.release(self)?;
        }
        // A concurrent check or second close can still borrow the record.
        // Explicit unlock belongs to the final reference, after the sync.
        *self.on_drop.lock().map_err(|_| StoreError::Closed)? = Disposition::Handoff;
        Ok(())
    }

    pub(super) fn conflicts(&self) -> Result<bool> {
        let independent = identity::independent(&self.sidecar, self.descriptor()?)?;
        match acquire(independent) {
            Ok(_) => Ok(false),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    pub(super) fn check(&self) -> Result<()> {
        identity::check_held(self)?;
        if let Some(stamp) = &self.stamp {
            stamp.check(self)?;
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
