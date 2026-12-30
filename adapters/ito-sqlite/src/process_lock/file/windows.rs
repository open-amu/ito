//! NTFS identities include the full volume serial and all 128 bits of the
//! file number. A name probe uses the same pinned path walk as SQLite.

use super::Reservation;
use crate::{Result, StoreError, open};
use ito_ports::store::History;
use ito_winfs_sys::handles;
use sha2::{Digest, Sha256};
use std::{fs::File, path::Path};

pub(super) use ito_winfs_sys::flush_directory;

pub(super) fn directory(path: &Path) -> Result<File> {
    Ok(open::Directory::open(path)?.flush_handle()?)
}

// On local NTFS each containing-sync-root query can leave an OS handle
// behind. Use the directory pinned at reservation for recurring checks.
// A proof still requires a fresh path walk and independent lock attempt.
fn member(lock: &Reservation, path: &Path) -> Result<File> {
    let directory = lock.directory.as_ref().ok_or(StoreError::Closed)?;
    directory.read_member(path.file_name().ok_or(StoreError::Configuration)?)
}

pub(super) fn check_held(lock: &Reservation) -> Result<()> {
    let file = lock.descriptor()?;
    handles::check_kind(file, false)?;
    if handles::identity(&member(lock, &lock.sidecar)?)? != handles::identity(file)? {
        return Err(StoreError::Configuration);
    }
    Ok(())
}

pub(super) fn check_file(name: &Path, file: &File) -> Result<()> {
    independent(name, file).map(drop)
}

pub(super) fn independent(name: &Path, file: &File) -> Result<File> {
    handles::check_kind(file, false)?;
    let probe = open::read_file(name)?;
    if handles::identity(&probe)? != handles::identity(file)? {
        return Err(StoreError::Configuration);
    }
    Ok(probe)
}

#[derive(PartialEq, Eq)]
pub(super) struct Pair {
    database: (u64, u128),
    lock: (u64, u128),
}

impl Pair {
    pub(super) fn read(path: &Path, file: &File) -> Result<Self> {
        Ok(Self {
            database: handles::identity(&open::read_file(path)?)?,
            lock: handles::identity(file)?,
        })
    }

    pub(super) fn binding(&self, parent: &File, history: History) -> Result<Option<[u8; 32]>> {
        #[cfg(test)]
        match std::env::var("ITO_TEST_VOLUME").as_deref() {
            Ok("unsupported") => return Ok(None),
            Ok("io") => {
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into());
            }
            _ => {}
        }
        let (volume, _) = handles::identity(parent)?;
        if self.database.0 != volume || self.lock.0 != volume {
            return Ok(None);
        }
        Ok(Some(
            Sha256::new()
                .chain_update(history.profile.get().to_be_bytes())
                .chain_update(history.epoch.get().to_be_bytes())
                .chain_update(volume.to_be_bytes())
                .chain_update(self.database.1.to_be_bytes())
                .chain_update(self.lock.1.to_be_bytes())
                .finalize()
                .into(),
        ))
    }

    pub(super) fn check(&self, path: &Path, lock: &Reservation) -> Result<()> {
        if handles::identity(&member(lock, path)?)? != self.database
            || handles::identity(lock.descriptor()?)? != self.lock
        {
            return Err(StoreError::Unauthorized);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
