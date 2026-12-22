//! Windows protects each slot under the signed-in user. Only complete
//! protected blobs can acquire a name and a second writer cannot replace one.

use crate::{
    KeySlot, KeyStore, SecretKey,
    account::{SERVICE, account},
};
use ito_ports::{sources::SourceError, store::ProfileId};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use windows_dpapi::{Scope, decrypt_data, encrypt_data};
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

const UNAVAILABLE: SourceError = SourceError::KeyUnavailable;
const MAX_BLOB: u64 = 4096;

/// DPAPI under the current Windows user. The host selects a stable private
/// directory, maintains its ACL and retains version files across upgrades.
pub struct UserDataProtection {
    directory: PathBuf,
}

impl UserDataProtection {
    /// Bind an existing private directory. Never select a fallback location.
    pub fn new(directory: &Path) -> Result<Self, SourceError> {
        if !directory.is_absolute() || !directory.is_dir() {
            return Err(UNAVAILABLE);
        }
        Ok(Self {
            directory: directory.to_owned(),
        })
    }

    fn location(&self, profile: ProfileId, slot: KeySlot) -> (PathBuf, String) {
        let identity = format!("{SERVICE}/{}", account(profile, slot));
        let file = format!("{}.dpapi", identity.replace('/', "_"));
        (self.directory.join(file), identity)
    }
}

impl KeyStore for UserDataProtection {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        let (path, identity) = self.location(profile, slot);
        let mut blob = Vec::new();
        let size = File::open(path)
            .and_then(|file| file.take(MAX_BLOB + 1).read_to_end(&mut blob))
            .map_err(|_| UNAVAILABLE)?;
        if size == 0 || size as u64 > MAX_BLOB {
            return Err(UNAVAILABLE);
        }
        let bytes = Zeroizing::new(
            decrypt_data(&blob, Scope::User, Some(identity.as_bytes())).map_err(|_| UNAVAILABLE)?,
        );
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
        let (path, identity) = self.location(profile, slot);
        let blob = encrypt_data(key.as_bytes(), Scope::User, Some(identity.as_bytes()))
            .map_err(|_| UNAVAILABLE)?;
        if blob.is_empty() || blob.len() as u64 > MAX_BLOB {
            return Err(UNAVAILABLE);
        }
        let mut file = NamedTempFile::new_in(&self.directory).map_err(|_| UNAVAILABLE)?;
        file.write_all(&blob)
            .and_then(|_| file.as_file().sync_all())
            .map_err(|_| UNAVAILABLE)?;
        file.persist_noclobber(path).map_err(|_| UNAVAILABLE)?;
        Ok(())
    }
}
