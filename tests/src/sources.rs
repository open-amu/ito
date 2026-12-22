//! Only this ephemeral test vault holds the original values. Lookup issues
//! opaque tickets, never an encryption algorithm or a persisted test key.

use ito_ports::sources::{
    SealedSources, SourceBinding, SourceContext, SourceError, SourceList, SourceVault,
};
use std::sync::Mutex;

/// An observable callback boundary for deterministic faults.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Step {
    /// Compare or bind the full ordered list.
    Tag,
    /// Issue the envelope for the indicated one-based slot.
    Seal(u16),
}

#[derive(Default)]
struct Ledger {
    originals: Vec<(SourceBinding, Option<ito_domain::ManifestId>, Vec<u8>)>,
    tickets: Vec<(SourceContext, String)>,
}

type Gate = dyn Fn(Step) -> Result<(), SourceError> + Send + Sync;

/// A test-only keychain with per-binding stable tags and fresh opaque tickets.
#[derive(Default)]
pub struct Vault {
    ledger: Mutex<Ledger>,
    gate: Option<Box<Gate>>,
    length: Option<usize>,
}

impl Vault {
    /// Run a test hook before each key operation, outside the ledger mutex.
    pub fn with_gate(
        gate: impl Fn(Step) -> Result<(), SourceError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            gate: Some(Box::new(gate)),
            ..Self::default()
        }
    }

    /// Force each ticket to this length to test protection limits.
    pub fn returning_bytes(length: usize) -> Self {
        Self {
            length: Some(length),
            ..Self::default()
        }
    }

    fn check(&self, step: Step) -> Result<(), SourceError> {
        match &self.gate {
            Some(gate) => gate(step),
            None => Ok(()),
        }
    }

    fn envelope(&self, index: usize) -> Vec<u8> {
        let mut bytes = ticket(index).to_vec();
        bytes[8] = b'E';
        if let Some(length) = self.length {
            bytes.resize(length, 0xa5);
        }
        bytes
    }

    /// Number of seals ever issued, including uncommitted ones.
    pub fn issued(&self) -> usize {
        self.ledger.lock().expect("test vault").tickets.len()
    }

    /// Check each saved ticket and its entire reconstructed context against
    /// the original inputs. A successful lookup alone cannot authorize a slot.
    pub fn verify(&self, sealed: &SealedSources, original: &SourceList) {
        self.verify_batch(sealed, None, original);
    }

    /// A metadata batch has a separate replay scope even for identical inputs.
    pub fn verify_metadata(
        &self,
        sealed: &ito_ports::sources::SealedMetadata,
        original: &SourceList,
    ) {
        self.verify_batch(sealed.sources(), Some(sealed.manifest_id()), original);
    }

    fn verify_batch(
        &self,
        sealed: &SealedSources,
        manifest: Option<ito_domain::ManifestId>,
        original: &SourceList,
    ) {
        let ledger = self.ledger.lock().expect("test vault");
        assert_eq!(sealed.entries().len(), original.entries().len());
        let index = position(sealed.tag());
        assert!(ticket(index) == *sealed.tag());
        let (binding, layout, canonical) = &ledger.originals[index];
        assert_eq!(*layout, manifest);
        assert_eq!(*binding, sealed.binding());
        assert!(*canonical == encode(original));
        for (i, (saved, clear)) in sealed.entries().iter().zip(original.entries()).enumerate() {
            let serial = position(saved.ciphertext());
            assert!(self.envelope(serial) == saved.ciphertext());
            let (context, value) = &ledger.tickets[serial];
            assert_eq!(context.binding, *binding);
            assert_eq!(usize::from(context.count), original.entries().len());
            assert_eq!(sealed.context(context.ordinal).as_ref(), Some(context));
            assert_eq!(context.ordinal as usize, i + 1);
            assert_eq!(context.kind, saved.kind());
            assert_eq!(context.tier, saved.tier());
            assert_eq!(&context.tag, sealed.tag());
            assert_eq!(saved.kind(), clear.kind());
            assert_eq!(saved.tier(), clear.tier());
            assert!(value == clear.value());
        }
    }
}

fn encode(list: &SourceList) -> Vec<u8> {
    let mut bytes = Vec::new();
    list.authenticate(|part| bytes.extend_from_slice(part));
    bytes
}

fn ticket(index: usize) -> [u8; 32] {
    let mut bytes = [0; 32];
    bytes[..8].copy_from_slice(&(index as u64 + 1).to_be_bytes());
    bytes
}

fn position(bytes: &[u8]) -> usize {
    let serial = u64::from_be_bytes(bytes[..8].try_into().expect("test ticket"));
    usize::try_from(serial).expect("small test set") - 1
}

impl Vault {
    fn record(
        &self,
        binding: SourceBinding,
        manifest: Option<ito_domain::ManifestId>,
        sources: &SourceList,
    ) -> Result<[u8; 32], SourceError> {
        self.check(Step::Tag)?;
        let key = (binding, manifest, encode(sources));
        let mut ledger = self.ledger.lock().expect("test vault");
        if let Some(index) = ledger.originals.iter().position(|known| known == &key) {
            return Ok(ticket(index));
        }
        let tag = ticket(ledger.originals.len());
        ledger.originals.push(key);
        Ok(tag)
    }
}

impl SourceVault for Vault {
    fn tag(&self, binding: SourceBinding, sources: &SourceList) -> Result<[u8; 32], SourceError> {
        self.record(binding, None, sources)
    }

    fn metadata_tag(
        &self,
        binding: SourceBinding,
        manifest: ito_domain::ManifestId,
        sources: &SourceList,
    ) -> Result<[u8; 32], SourceError> {
        self.record(binding, Some(manifest), sources)
    }

    fn seal(&self, context: SourceContext, value: &str) -> Result<Vec<u8>, SourceError> {
        self.check(Step::Seal(context.ordinal))?;
        let mut ledger = self.ledger.lock().expect("test vault");
        let ciphertext = self.envelope(ledger.tickets.len());
        ledger.tickets.push((context, value.to_owned()));
        Ok(ciphertext)
    }
}
