//! Only the explicitly selected Secret Service collection may hold slots.
//! Readers share the collection lock. Insertion holds it exclusively across
//! search and create, and never replaces an item even if another client races.

use crate::{
    KeySlot, KeyStore, SecretKey,
    account::{SERVICE, account},
};
use ito_ports::{sources::SourceError, store::ProfileId};
use secret_service::{EncryptionType, blocking::SecretService};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions, TryLockError},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

const UNAVAILABLE: SourceError = SourceError::KeyUnavailable;
const LOCK_WAIT: Duration = Duration::from_millis(250);
const RETRY: Duration = Duration::from_millis(5);

enum Access {
    Read,
    Insert,
}

/// A host-selected, already unlocked desktop Secret Service collection.
/// The host must use the same stable private directory in every process
/// accessing this collection. No fallback to another alias or a plain session.
/// Each call owns one lock file until its collection operation returns.
/// On contention the caller waits up to 250 ms for the lock, then receives
/// `KeyUnavailable` and can retry. This budget excludes Secret Service I/O.
pub struct SecretServiceStore {
    alias: String,
    lock: PathBuf,
}

impl SecretServiceStore {
    /// Bind the unlocked default collection to the session's stable
    /// XDG runtime directory. Reject aliases, shared paths and other users.
    /// Selecting the store neither connects to D-Bus nor creates its lock.
    pub fn desktop(directory: &Path) -> Result<Self, SourceError> {
        use std::os::unix::fs::MetadataExt;
        let metadata = directory.symlink_metadata().map_err(|_| UNAVAILABLE)?;
        if !metadata.is_dir()
            || metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.mode() & 0o777 != 0o700
        {
            return Err(UNAVAILABLE);
        }
        Self::new("default", directory)
    }

    /// Choose a collection alias and the application's shared private lock
    /// directory. The first operation connects to the desktop session bus.
    pub fn new(alias: &str, directory: &Path) -> Result<Self, SourceError> {
        if alias.is_empty() || !directory.is_absolute() || !directory.is_dir() {
            return Err(UNAVAILABLE);
        }
        Ok(Self {
            alias: alias.to_owned(),
            lock: directory.join("ito-source-keys.lock"),
        })
    }

    fn guard(&self, access: Access) -> Result<File, SourceError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&self.lock)
            .map_err(|_| UNAVAILABLE)?;
        // Independently opened descriptors contend even in the same process.
        // A blocking flock could hold an admission slot through shutdown.
        let start = Instant::now();
        while start.elapsed() < LOCK_WAIT {
            let result = match access {
                Access::Read => file.try_lock_shared(),
                Access::Insert => file.try_lock(),
            };
            match result {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) => {
                    thread::sleep(RETRY.min(LOCK_WAIT.saturating_sub(start.elapsed())));
                }
                Err(TryLockError::Error(error))
                    if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(TryLockError::Error(_)) => return Err(UNAVAILABLE),
            }
        }
        Err(UNAVAILABLE)
    }
}

fn attributes(name: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", SERVICE), ("account", name)])
}

impl KeyStore for SecretServiceStore {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        let service = SecretService::connect(EncryptionType::Dh).map_err(|_| UNAVAILABLE)?;
        let collection = service
            .get_collection_by_alias(&self.alias)
            .map_err(|_| UNAVAILABLE)?;
        collection.ensure_unlocked().map_err(|_| UNAVAILABLE)?;
        let _guard = self.guard(Access::Read)?;
        let items = collection
            .search_items(attributes(&account(profile, slot)))
            .map_err(|_| UNAVAILABLE)?;
        let [item] = items.as_slice() else {
            return Err(UNAVAILABLE);
        };
        item.ensure_unlocked().map_err(|_| UNAVAILABLE)?;
        let bytes = Zeroizing::new(item.get_secret().map_err(|_| UNAVAILABLE)?);
        Ok(SecretKey::new(
            bytes.as_slice().try_into().map_err(|_| UNAVAILABLE)?,
        ))
    }

    fn insert(
        &self,
        profile: ProfileId,
        slot: KeySlot,
        key: &SecretKey,
    ) -> Result<(), SourceError> {
        let service = SecretService::connect(EncryptionType::Dh).map_err(|_| UNAVAILABLE)?;
        let collection = service
            .get_collection_by_alias(&self.alias)
            .map_err(|_| UNAVAILABLE)?;
        collection.ensure_unlocked().map_err(|_| UNAVAILABLE)?;
        let name = account(profile, slot);
        let _guard = self.guard(Access::Insert)?;
        if !collection
            .search_items(attributes(&name))
            .map_err(|_| UNAVAILABLE)?
            .is_empty()
        {
            return Err(UNAVAILABLE);
        }
        collection
            .create_item(
                "Ito source key",
                attributes(&name),
                key.as_bytes(),
                false,
                "application/octet-stream",
            )
            .map_err(|_| UNAVAILABLE)?;
        Ok(())
    }
}
