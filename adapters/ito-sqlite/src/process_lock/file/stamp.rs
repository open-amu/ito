//! The first eight bytes are the last pre-existing execution ID. A digest
//! binds it to this database, storage history and physical lock file.

use crate::{Result, SqliteStore, StoreError};
use ito_ports::store::History;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, Metadata},
    io::{Seek, Write},
    os::unix::fs::{FileExt, MetadataExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const SIZE: usize = 8 + 32;

pub(super) type Identities = [[u8; 32]; 2];

pub(super) fn identities(
    path: &Path,
    file: &File,
    created: fn(&Metadata) -> std::io::Result<SystemTime>,
) -> Result<Option<Identities>> {
    let database = path.symlink_metadata()?;
    let lock = file.metadata()?;
    let first = identity(&database, created(&database))?;
    let second = identity(&lock, created(&lock))?;
    Ok(first.zip(second).map(|(db, held)| [db, held]))
}

fn device(metadata: &Metadata) -> u64 {
    #[cfg(test)]
    if std::env::var_os("ITO_TEST_REMOUNT_DEVICE").is_some() {
        return metadata.dev() ^ 1;
    }
    metadata.dev()
}

fn identity(metadata: &Metadata, created: std::io::Result<SystemTime>) -> Result<Option<[u8; 32]>> {
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(StoreError::Configuration);
    }
    // On Linux the filesystem may lack STATX_BTIME. Never substitute
    // a mutable timestamp or suppress an unrelated metadata error.
    let created = match created {
        Err(error) if error.kind() == std::io::ErrorKind::Unsupported => return Ok(None),
        result => result?,
    };
    // A missing birth time can also be reported as a successful zero
    // timestamp on macOS. Never qualify an identity on that signal.
    let Ok(created) = created.duration_since(UNIX_EPOCH) else {
        return Ok(None);
    };
    if created.is_zero() {
        return Ok(None);
    }
    let mut result = [0; 32];
    result[..8].copy_from_slice(&device(metadata).to_be_bytes());
    result[8..16].copy_from_slice(&metadata.ino().to_be_bytes());
    result[16..].copy_from_slice(&created.as_nanos().to_be_bytes());
    Ok(Some(result))
}

pub(super) fn check_file(name: &Path, file: &File) -> Result<()> {
    let held = file.metadata()?;
    let named = name.symlink_metadata()?;
    if !held.is_file()
        || held.nlink() != 1
        || !named.is_file()
        || (device(&named), named.ino()) != (device(&held), held.ino())
    {
        return Err(StoreError::Configuration);
    }
    Ok(())
}

pub(super) struct Stamp {
    database: PathBuf,
    history: History,
    bytes: [u8; SIZE],
}

impl Stamp {
    pub(super) fn open(
        path: &Path,
        file: &mut File,
        store: &SqliteStore,
        fresh: bool,
        physical: Identities,
    ) -> Result<Self> {
        let mut stamp = Self {
            database: path.to_owned(),
            history: store.history(),
            bytes: [0; SIZE],
        };
        let last: u64 = store.read(|db| {
            Ok(db.query_row(
                "SELECT coalesce(max(execution_id),0) FROM executions",
                [],
                |row| row.get(0),
            )?)
        })?;
        if !fresh && file.metadata()?.len() == SIZE as u64 {
            file.read_exact_at(&mut stamp.bytes, 0)?;
            if stamp.floor() <= last && stamp.record(physical, stamp.floor()) == stamp.bytes {
                return Ok(stamp);
            }
        }
        // Truncation or a torn write loses coverage, never the lower bound.
        // Finish the new record before any registration is possible.
        stamp.bytes = stamp.record(physical, last);
        file.set_len(0)?;
        file.rewind()?;
        file.write_all(&stamp.bytes)?;
        file.sync_all()?;
        File::open(path.parent().ok_or(StoreError::Configuration)?)?.sync_all()?;
        Ok(stamp)
    }

    pub(super) fn floor(&self) -> u64 {
        let mut value = [0; 8];
        value.copy_from_slice(&self.bytes[..8]);
        u64::from_be_bytes(value)
    }

    fn record(&self, [database, lock]: Identities, floor: u64) -> [u8; SIZE] {
        let digest = Sha256::new()
            .chain_update(b"ito-process-lock-v1")
            .chain_update(self.history.profile.get().to_be_bytes())
            .chain_update(self.history.epoch.get().to_be_bytes())
            .chain_update(database)
            .chain_update(lock)
            .chain_update(floor.to_be_bytes())
            .finalize();
        let mut bytes = [0; SIZE];
        bytes[..8].copy_from_slice(&floor.to_be_bytes());
        bytes[8..].copy_from_slice(&digest);
        bytes
    }

    pub(super) fn check(&self, file: &File) -> Result<()> {
        let mut current = [0; SIZE];
        let physical =
            identities(&self.database, file, Metadata::created)?.ok_or(StoreError::Unauthorized)?;
        if file.metadata()?.len() != SIZE as u64
            || self.record(physical, self.floor()) != self.bytes
        {
            return Err(StoreError::Unauthorized);
        }
        file.read_exact_at(&mut current, 0)?;
        if current != self.bytes {
            return Err(StoreError::Unauthorized);
        }
        Ok(())
    }
}
