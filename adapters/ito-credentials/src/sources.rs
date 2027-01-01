//! The profile is selected by the host, never inferred from untrusted
//! storage. Verify every slot and the complete replay tag before success.

mod edit;
pub use edit::TrackerEdit;

use hmac::{Hmac, Mac};
use ito_domain::ManifestId;
use ito_ports::{
    sources::{
        SealedMetadata, SealedSources, SourceBinding, SourceContext, SourceError, SourceList,
        SourceVault,
    },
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
    version: Option<KeyVersion>,
}

impl<'a> Vault<'a> {
    /// Binding a provider does not generate keys or perform any I/O.
    pub fn new(store: &'a dyn KeyStore, profile: ProfileId, version: KeyVersion) -> Self {
        Self {
            store,
            profile,
            version: Some(version),
        }
    }

    /// Authenticate older sources or their replay tag without selecting
    /// a current encryption slot. No key can be inserted or used for writing.
    pub fn reader(store: &'a dyn KeyStore, profile: ProfileId) -> Self {
        Self {
            store,
            profile,
            version: None,
        }
    }

    fn write_version(&self) -> Result<KeyVersion, SourceError> {
        self.version.ok_or(SourceError::KeyUnavailable)
    }

    /// Initialize a *new* profile explicitly. If the second insertion fails,
    /// keep the replay key and use rotate to finish provisioning a fresh slot.
    /// Never call this to repair a lost key in an existing profile.
    pub fn provision(&self) -> Result<(), SourceError> {
        self.write_version()?;
        self.store
            .insert(self.profile, KeySlot::Replay, &SecretKey::generate()?)?;
        self.rotate()
    }

    /// Insert a new encryption key only if the profile replay key is available.
    /// The host publishes the new version after this succeeds.
    pub fn rotate(&self) -> Result<(), SourceError> {
        let version = self.write_version()?;
        self.store.load(self.profile, KeySlot::Replay)?;
        self.store.insert(
            self.profile,
            KeySlot::Encryption(version),
            &SecretKey::generate()?,
        )
    }

    fn owner(&self, binding: SourceBinding) -> Result<(), SourceError> {
        if binding.profile != self.profile {
            return Err(INVALID);
        }
        Ok(())
    }

    fn replay_key(&self, binding: SourceBinding) -> Result<Hmac<Sha256>, SourceError> {
        self.owner(binding)?;
        let key = self.store.load(self.profile, KeySlot::Replay)?;
        Hmac::<Sha256>::new_from_slice(key.as_bytes()).map_err(|_| INVALID)
    }

    fn replay(
        mut mac: Hmac<Sha256>,
        binding: SourceBinding,
        manifest: Option<ManifestId>,
    ) -> Hmac<Sha256> {
        match manifest {
            None => mac.update(b"ito.sources.replay.v1"),
            Some(id) => {
                mac.update(b"ito.sources.metadata.v1");
                mac.update(&id.get().to_be_bytes());
            }
        }
        binding.authenticate(|part| mac.update(part));
        mac
    }

    /// Authenticate an authorized attachment in place. No plaintext leaves
    /// the adapter and verification alone grants no network authority.
    pub fn verify(&self, sources: &SealedSources) -> Result<(), SourceError> {
        self.verify_each(sources, None, |_, _, _| {})
    }

    /// Verify the separate batch obtained from host-validated outer metainfo.
    pub fn verify_metadata(&self, metadata: &SealedMetadata) -> Result<(), SourceError> {
        self.verify_each(
            metadata.sources(),
            Some(metadata.manifest_id()),
            |_, _, _| {},
        )
    }

    // A visited slot is authenticated individually. Private staging stays
    // within the adapter and must not be used until the full batch passes.
    pub(crate) fn verify_each(
        &self,
        sources: &SealedSources,
        manifest: Option<ManifestId>,
        visit: impl FnMut(SourceContext, &str, &Hmac<Sha256>),
    ) -> Result<(), SourceError> {
        self.authenticated(sources, manifest, visit).map(drop)
    }

    // Keep the authenticated write inputs within this call. A changed
    // batch must use exactly the replay key that authenticated its owner.
    fn authenticated(
        &self,
        sources: &SealedSources,
        manifest: Option<ManifestId>,
        mut visit: impl FnMut(SourceContext, &str, &Hmac<Sha256>),
    ) -> Result<(Hmac<Sha256>, KeyVersion, SecretKey), SourceError> {
        self.owner(sources.binding())?;
        let first = sources.entries().first().ok_or(INVALID)?;
        let version = envelope::version(first.ciphertext())?;
        let mut address = self.replay_key(sources.binding())?;
        let replay = Self::replay(address.clone(), sources.binding(), manifest);
        address.update(b"ito.tracker.address.v1");
        sources.binding().authenticate(|part| address.update(part));
        let mut mac = replay.clone();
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
            visit(context, value, &address);
        }
        mac.verify_slice(sources.tag()).map_err(|_| INVALID)?;
        Ok((replay, version, key))
    }
}

impl SourceVault for Vault<'_> {
    fn tag(&self, binding: SourceBinding, sources: &SourceList) -> Result<[u8; 32], SourceError> {
        let mut mac = Self::replay(self.replay_key(binding)?, binding, None);
        sources.authenticate(|part| mac.update(part));
        Ok(mac.finalize().into_bytes().into())
    }

    fn metadata_tag(
        &self,
        binding: SourceBinding,
        manifest: ManifestId,
        sources: &SourceList,
    ) -> Result<[u8; 32], SourceError> {
        let mut mac = Self::replay(self.replay_key(binding)?, binding, Some(manifest));
        sources.authenticate(|part| mac.update(part));
        Ok(mac.finalize().into_bytes().into())
    }

    fn seal(&self, context: SourceContext, value: &str) -> Result<Vec<u8>, SourceError> {
        self.owner(context.binding)?;
        context.authenticate_value(value, |_| {})?;
        let version = self.write_version()?;
        let key = self
            .store
            .load(self.profile, KeySlot::Encryption(version))?;
        envelope::seal(context, value, version, &key)
    }

    fn seal_sources(
        &self,
        binding: SourceBinding,
        list: &SourceList,
        tag: [u8; 32],
    ) -> Result<SealedSources, SourceError> {
        self.owner(binding)?;
        let version = self.write_version()?;
        let key = self
            .store
            .load(self.profile, KeySlot::Encryption(version))?;
        list.seal_with(binding, tag, |context, value| {
            envelope::seal(context, value, version, &key)
        })
    }
}
