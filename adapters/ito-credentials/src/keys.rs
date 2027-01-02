//! The replay key is stable across encryption rotations. A failed lookup
//! never authorizes regeneration or replacement of either kind of key.

pub use ito_ports::sources::KeyVersion;

use ito_ports::{sources::SourceError, store::ProfileId};
use zeroize::Zeroizing;

/// Independent system keychain items within one profile.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum KeySlot {
    /// Stable list commitment, retained for replay after release.
    Replay,
    /// Authenticated encryption key for this version only.
    Encryption(KeyVersion),
}

/// Key material has no formatting, copy or serialization implementation.
pub struct SecretKey(Zeroizing<[u8; 32]>);

impl SecretKey {
    /// Import a key from a trusted host provider.
    pub fn new(bytes: [u8; 32]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// Borrow only for protected storage or a cryptographic operation.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub(super) fn generate() -> Result<Self, SourceError> {
        let mut key = Self::new([0; 32]);
        getrandom::fill(key.0.as_mut()).map_err(|_| SourceError::KeyUnavailable)?;
        Ok(key)
    }
}

/// Trusted host implementation. Scope every operation to both profile and slot.
/// The host must retain old versions while live records or backups need them.
pub trait KeyStore {
    /// Missing, malformed and inaccessible items fail closed.
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError>;

    /// Atomically create a fresh item. Never update an existing item.
    fn insert(&self, profile: ProfileId, slot: KeySlot, key: &SecretKey)
    -> Result<(), SourceError>;
}
