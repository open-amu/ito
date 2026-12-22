//! Only the explicitly selected Secret Service collection may hold slots.
//! A shared host lock serializes search/create across processes. Even if a
//! foreign client ignores it, a duplicate can never overwrite an existing key.

use crate::{
    KeySlot, KeyStore, SecretKey,
    account::{SERVICE, account},
};
use ito_ports::{sources::SourceError, store::ProfileId};
use secret_service::{EncryptionType, blocking::SecretService};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const UNAVAILABLE: SourceError = SourceError::KeyUnavailable;

/// A host-selected, already unlocked desktop Secret Service collection.
/// The host must use the same stable private directory in every process
/// accessing this collection. No fallback to another alias or a plain session.
pub struct SecretServiceStore {
    alias: String,
    lock: PathBuf,
}

impl SecretServiceStore {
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

    fn guard(&self) -> Result<File, SourceError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&self.lock)
            .map_err(|_| UNAVAILABLE)?;
        file.try_lock().map_err(|_| UNAVAILABLE)?;
        Ok(file)
    }
}

fn attributes(name: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", SERVICE), ("account", name)])
}

impl KeyStore for SecretServiceStore {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        let _guard = self.guard()?;
        let service = SecretService::connect(EncryptionType::Dh).map_err(|_| UNAVAILABLE)?;
        let collection = service
            .get_collection_by_alias(&self.alias)
            .map_err(|_| UNAVAILABLE)?;
        collection.ensure_unlocked().map_err(|_| UNAVAILABLE)?;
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
        let _guard = self.guard()?;
        let service = SecretService::connect(EncryptionType::Dh).map_err(|_| UNAVAILABLE)?;
        let collection = service
            .get_collection_by_alias(&self.alias)
            .map_err(|_| UNAVAILABLE)?;
        collection.ensure_unlocked().map_err(|_| UNAVAILABLE)?;
        let name = account(profile, slot);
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
