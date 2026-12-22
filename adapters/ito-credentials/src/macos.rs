//! All lookups and insertions target one host-selected macOS keychain.
//! No operation searches other keychains or updates an existing item.

#[cfg(test)]
mod tests;

use ito_ports::{sources::SourceError, store::ProfileId};
use security_framework::os::macos::keychain::SecKeychain;

use crate::{KeySlot, KeyStore, SecretKey};

// Durable namespace. A new envelope version may still require old keys.
const SERVICE: &str = "com.github.open-amu.ito.sources.v1";

fn account(profile: ProfileId, slot: KeySlot) -> String {
    let id = profile.get();
    match slot {
        KeySlot::Replay => format!("profile/{id}/replay"),
        KeySlot::Encryption(version) => format!("profile/{id}/encryption/{}", version.get()),
    }
}

/// A macOS file keychain chosen and unlocked by the host. The host owns
/// access control, interaction policy and the lifetime of every key version.
pub struct Keychain {
    chain: SecKeychain,
}

impl Keychain {
    /// Bind all operations to this keychain without consulting system defaults.
    pub fn new(chain: SecKeychain) -> Self {
        Self { chain }
    }
}

impl KeyStore for Keychain {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        let (password, _) = self
            .chain
            .find_generic_password(SERVICE, &account(profile, slot))
            .map_err(|_| SourceError::KeyUnavailable)?;
        // Borrow the system-owned buffer until the single fixed-size import.
        let bytes = password
            .as_ref()
            .try_into()
            .map_err(|_| SourceError::KeyUnavailable)?;
        Ok(SecretKey::new(bytes))
    }

    fn insert(
        &self,
        profile: ProfileId,
        slot: KeySlot,
        key: &SecretKey,
    ) -> Result<(), SourceError> {
        // add_generic_password makes the duplicate check and insertion one
        // system operation. A concurrent provisioner cannot replace a key.
        self.chain
            .add_generic_password(SERVICE, &account(profile, slot), key.as_bytes())
            .map_err(|_| SourceError::KeyUnavailable)
    }
}
