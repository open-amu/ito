//! The profile is selected by the host, never inferred from untrusted
//! storage. Verify every slot and the complete replay tag before success.

use hmac::{Hmac, Mac};
use ito_ports::{
    sources::{SealedSources, SourceBinding, SourceContext, SourceError, SourceList, SourceVault},
    store::ProfileId,
};
use sha2::Sha256;

use super::{KeySlot, KeyStore, KeyVersion, SecretKey, envelope};

const INVALID: SourceError = SourceError::ProtectionFailed;

/// Borrow a host key provider for one profile. Changing the version selects
/// the key for new writes only. Reads use authenticated version references.
pub struct Vault<'a> {
    store: &'a dyn KeyStore,
    profile: ProfileId,
    version: KeyVersion,
}

impl<'a> Vault<'a> {
    /// Binding a provider does not generate keys or perform any I/O.
    pub fn new(store: &'a dyn KeyStore, profile: ProfileId, version: KeyVersion) -> Self {
        Self {
            store,
            profile,
            version,
        }
    }

    /// Initialize a *new* profile explicitly. If the second insertion fails,
    /// keep the replay key and use rotate to finish provisioning a fresh slot.
    /// Never call this to repair a lost key in an existing profile.
    pub fn provision(&self) -> Result<(), SourceError> {
        self.store
            .insert(self.profile, KeySlot::Replay, &SecretKey::generate()?)?;
        self.rotate()
    }

    /// Insert a new encryption key only if the profile replay key is available.
    /// The host publishes the new version after this succeeds.
    pub fn rotate(&self) -> Result<(), SourceError> {
        self.store.load(self.profile, KeySlot::Replay)?;
        self.store.insert(
            self.profile,
            KeySlot::Encryption(self.version),
            &SecretKey::generate()?,
        )
    }

    fn owner(&self, binding: SourceBinding) -> Result<(), SourceError> {
        if binding.profile != self.profile {
            return Err(INVALID);
        }
        Ok(())
    }

    fn replay(&self, binding: SourceBinding) -> Result<Hmac<Sha256>, SourceError> {
        self.owner(binding)?;
        let key = self.store.load(self.profile, KeySlot::Replay)?;
        let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).map_err(|_| INVALID)?;
        mac.update(b"ito.sources.replay.v1");
        binding.authenticate(|part| mac.update(part));
        Ok(mac)
    }

    /// Authenticate an authorized attachment in place. No plaintext leaves
    /// the adapter and verification alone grants no network authority.
    pub fn verify(&self, sources: &SealedSources) -> Result<(), SourceError> {
        self.owner(sources.binding())?;
        let first = sources.entries().first().ok_or(INVALID)?;
        let version = envelope::version(first.ciphertext())?;
        let mut mac = self.replay(sources.binding())?;
        let key = self
            .store
            .load(self.profile, KeySlot::Encryption(version))?;
        for (ordinal, entry) in (1..=u16::MAX).zip(sources.entries()) {
            let context = sources.context(ordinal).ok_or(INVALID)?;
            let clear = envelope::open(context, entry.ciphertext(), version, &key)?;
            let value = str::from_utf8(&clear).map_err(|_| INVALID)?;
            context
                .authenticate_value(value, |part| mac.update(part))
                .map_err(|_| INVALID)?;
        }
        mac.verify_slice(sources.tag()).map_err(|_| INVALID)
    }
}

impl SourceVault for Vault<'_> {
    fn tag(&self, binding: SourceBinding, sources: &SourceList) -> Result<[u8; 32], SourceError> {
        let mut mac = self.replay(binding)?;
        sources.authenticate(|part| mac.update(part));
        Ok(mac.finalize().into_bytes().into())
    }

    fn seal(&self, context: SourceContext, value: &str) -> Result<Vec<u8>, SourceError> {
        self.owner(context.binding)?;
        context.authenticate_value(value, |_| {})?;
        let key = self
            .store
            .load(self.profile, KeySlot::Encryption(self.version))?;
        envelope::seal(context, value, self.version, &key)
    }

    fn seal_sources(
        &self,
        binding: SourceBinding,
        list: &SourceList,
        tag: [u8; 32],
    ) -> Result<SealedSources, SourceError> {
        self.owner(binding)?;
        let key = self
            .store
            .load(self.profile, KeySlot::Encryption(self.version))?;
        list.seal_with(binding, tag, |context, value| {
            envelope::seal(context, value, self.version, &key)
        })
    }
}
