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
    sync::{Arc, Mutex},
};

// Keep the same path budget as the Windows profile lock.
const SUFFIX: &str = ".ito-life";

/// Temporary owner while opening the database. On an error no backend
/// may have registered yet, so ordinary descriptor close is sufficient.
pub(crate) struct Reservation {
    file: File,
    #[cfg(unix)]
    stamp: Option<stamp::Stamp>,
    #[cfg(windows)]
    _directory: crate::open::Directory,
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
        file,
        #[cfg(unix)]
        stamp: None,
        #[cfg(windows)]
        _directory: directory,
    }))
}

impl Reservation {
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
            let stamp = stamp::Stamp::open(_path, &mut self.file, _store, _fresh)?;
            let prior = Prior::load(_store, stamp.floor())?;
            self.stamp = Some(stamp);
            return Ok(prior);
        }
        self.invalidate()?;
        Ok(Prior::default())
    }

    pub(super) fn check(&self) -> Result<()> {
        #[cfg(unix)]
        if let Some(stamp) = &self.stamp {
            stamp.check(&self.file)?;
        }
        Ok(())
    }

    pub(super) fn invalidate(&self) -> Result<()> {
        self.file.set_len(0)?;
        self.file.sync_all()?;
        Ok(())
    }
}
