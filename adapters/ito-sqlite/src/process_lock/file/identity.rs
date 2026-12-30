//! A mount number can be reused after unplugging a disk. Compare it only
//! between live observations, never in the persistent binding.

use crate::{Result, StoreError};
use ito_ports::store::History;
use sha2::{Digest, Sha256};
use std::num::NonZeroU64;
use std::{
    fs::{File, Metadata},
    io,
    os::unix::fs::MetadataExt,
    path::Path,
};

pub(super) fn independent(name: &Path, file: &File) -> Result<File> {
    let probe = File::options().read(true).write(true).open(name)?;
    check_file(name, file)?;
    check_file(name, &probe)?;
    Ok(probe)
}

pub(super) fn directory(path: &Path) -> Result<File> {
    Ok(File::open(path.parent().ok_or(StoreError::Configuration)?)?)
}

pub(super) fn flush_directory(directory: &File) -> io::Result<()> {
    directory.sync_all()
}

fn device(metadata: &Metadata) -> u64 {
    #[cfg(test)]
    if std::env::var_os("ITO_TEST_REMOUNT_DEVICE").is_some() {
        return metadata.dev() ^ 1;
    }
    metadata.dev()
}

fn key(metadata: &Metadata) -> Result<(u64, u64)> {
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(StoreError::Configuration);
    }
    Ok((device(metadata), metadata.ino()))
}

pub(super) fn check_held(lock: &super::Reservation) -> Result<()> {
    check_file(&lock.sidecar, lock.descriptor()?)
}

pub(super) fn check_file(name: &Path, file: &File) -> Result<()> {
    if key(&name.symlink_metadata()?)? != key(&file.metadata()?)? {
        return Err(StoreError::Configuration);
    }
    Ok(())
}

pub(super) struct Pair {
    database: (u64, u64),
    lock: (u64, u64),
}

impl Pair {
    pub(super) fn read(path: &Path, file: &File) -> Result<Self> {
        Ok(Self {
            database: key(&path.symlink_metadata()?)?,
            lock: key(&file.metadata()?)?,
        })
    }

    pub(super) fn binding(&self, parent: &File, history: History) -> Result<Option<[u8; 32]>> {
        let directory = device(&parent.metadata()?);
        if self.database.0 != directory || self.lock.0 != directory {
            // A bind-mounted file cannot borrow the directory's UUID.
            return Ok(None);
        }
        let (uuid, subvolume) = match identify(parent) {
            Ok(volume) => volume,
            Err(e) if e.kind() == io::ErrorKind::Unsupported => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        Ok(Some(self.digest(history, uuid, subvolume)))
    }

    fn digest(&self, history: History, uuid: [u8; 16], subvolume: Option<NonZeroU64>) -> [u8; 32] {
        let mut digest = Sha256::new()
            .chain_update(history.profile.get().to_be_bytes())
            .chain_update(history.epoch.get().to_be_bytes())
            .chain_update(uuid);
        if let Some(tree) = subvolume {
            digest.update(tree.get().to_be_bytes());
        }
        digest
            .chain_update(self.database.1.to_be_bytes())
            .chain_update(self.lock.1.to_be_bytes())
            .finalize()
            .into()
    }

    pub(super) fn check(&self, path: &Path, lock: &super::Reservation) -> Result<()> {
        let now = Self::read(path, lock.descriptor()?)?;
        if now.database != self.database || now.lock != self.lock {
            return Err(StoreError::Unauthorized);
        }
        Ok(())
    }
}

fn identify(parent: &File) -> io::Result<([u8; 16], Option<NonZeroU64>)> {
    #[cfg(test)]
    match std::env::var("ITO_TEST_VOLUME").as_deref() {
        Ok("unsupported") => return Err(io::ErrorKind::Unsupported.into()),
        Ok("io") => return Err(io::ErrorKind::PermissionDenied.into()),
        _ => {}
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return ito_volume_sys::volume_id(parent).map(|volume| (volume.uuid(), volume.subvolume()));
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = parent;
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests;
