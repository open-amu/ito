//! Admission of sensitive discovery sources. Neither the storage port nor
//! the native transfer session receives plaintext endpoints.

mod authentication;
mod endpoint;
mod list;
mod metadata;
mod metainfo;
mod names;
pub use metainfo::{
    ContentId, MAX_METAINFO_BYTES, MetainfoBytes, MetainfoLayout, MetainfoPlan, MetainfoStatus,
    MetainfoStore,
};
pub use names::{FileListing, FileName, TaskTitle, TorrentNames};
mod sealed;
mod trackers;
pub use trackers::TrackerBatch;
#[cfg(test)]
mod tests;

use alloc::{sync::Arc, vec::Vec};
use core::num::NonZeroU64;
use ito_domain::{ManifestId, SourceId, TaskId};

use crate::{
    acceptance::{Admission, Receipt, Request, Scope},
    files::{FileIdentity, FileStore, Manifest, Target},
    store::{CommitPlan, ProfileId, StoreFailure},
};
pub use list::{SourceEntry, SourceList};
pub use metadata::{MetadataAdmission, MetadataInput, MetadataPlan, MetadataStore, SealedMetadata};
pub use sealed::{SealedEntry, SealedSources};

/// Profile-scoped, nonzero encryption key reference, never recycled.
///
/// ```
/// use ito_ports::sources::KeyVersion;
/// let key = KeyVersion::new(1).expect("version");
/// ```
/// ```compile_fail
/// use ito_ports::sources::KeyVersion;
/// let key = KeyVersion::new(1).expect("version");
/// let _ = key.0;
/// ```
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct KeyVersion(NonZeroU64);

impl KeyVersion {
    /// Zero is reserved for invalid or missing references.
    pub const fn new(value: u64) -> Option<Self> {
        match NonZeroU64::new(value) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    /// Value embedded in the authenticated envelope header.
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

/// The durable source count. Magnets and manual insertion also cap input fields.
pub const MAX_SOURCES: usize = 128;
/// Maximum size of a decoded source in bytes.
pub const MAX_SOURCE_BYTES: usize = 4096;
/// Allow bounded space for format, key reference, nonce and authentication.
pub const MAX_CIPHERTEXT_BYTES: usize = MAX_SOURCE_BYTES + 256;

/// Discovery inputs have different authorization and protocol requirements.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SourceKind {
    /// HTTP, HTTPS or UDP announce URL.
    Tracker,
    /// URL list (BEP 19).
    WebSeed,
    /// HTTP seed protocol (BEP 17). Never interpret as a BEP 19 server.
    HttpSeed,
    /// A literal peer socket address. Requires a separate origin grant.
    ExplicitPeer,
}

/// Errors contain neither input fragments nor underlying keychain messages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceError {
    /// An input is malformed or unsupported.
    Invalid,
    /// A fixed intake or envelope limit was exceeded.
    Limit,
    /// The profile key is unavailable. Block instead of falling back.
    KeyUnavailable,
    /// An authenticated envelope could not be produced or verified.
    ProtectionFailed,
}

/// Stable through writer replacement and backup activation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SourceBinding {
    /// Owning key namespace.
    pub profile: ProfileId,
    /// Reserved by the store before the first key operation.
    pub task: TaskId,
    /// Immutable host-authenticated source version.
    pub source: SourceId,
}

/// Authenticate every field as associated data, including the ordered set
/// commitment. Never reuse an envelope for a different slot or task.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct SourceContext {
    /// Scope of the complete set.
    pub binding: SourceBinding,
    /// One-based position in first-occurrence order.
    pub ordinal: u16,
    /// Total number of distinct sources.
    pub count: u16,
    /// Protocol role.
    pub kind: SourceKind,
    /// Zero-based tracker tier, zero for all other roles.
    pub tier: u16,
    /// Keyed commitment to the entire set.
    pub tag: [u8; 32],
}

impl core::fmt::Debug for SourceContext {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SourceContext")
            .field("ordinal", &self.ordinal)
            .finish_non_exhaustive()
    }
}

/// Trusted host boundary. Use a profile key held in the system keychain.
/// No plaintext default implementation or generic decryption port exists.
/// Never retain the inputs or log backend errors that may contain them.
pub trait SourceVault {
    /// Produce a stable, domain-separated keyed tag over the binding and
    /// the list's canonical encoding, with a key distinct from encryption.
    /// Randomized ciphertext is unsuitable for replay comparison.
    fn tag(&self, binding: SourceBinding, sources: &SourceList) -> Result<[u8; 32], SourceError>;
    /// Commit to a distinct metadata namespace including the verified
    /// manifest ID. Never reuse the initial admission tag for a supplement.
    /// Providers that only support initial credentials reject this operation.
    fn metadata_tag(
        &self,
        _binding: SourceBinding,
        _manifest: ManifestId,
        _sources: &SourceList,
    ) -> Result<[u8; 32], SourceError> {
        Err(SourceError::ProtectionFailed)
    }
    /// Authenticated encryption with fresh nonces and versioned envelopes.
    /// Authenticate the complete context and envelope format.
    fn seal(&self, context: SourceContext, value: &str) -> Result<Vec<u8>, SourceError>;

    /// Protect one admission. Providers may acquire a key once and hold it
    /// only for this call. All slots must use the supplied owner and tag.
    fn seal_sources(
        &self,
        binding: SourceBinding,
        list: &SourceList,
        tag: [u8; 32],
    ) -> Result<SealedSources, SourceError> {
        list.seal_with(binding, tag, |context, value| self.seal(context, value))
    }
}

/// File-backed creation and subsequent edits to the effective tracker batch.
/// The vault authenticates the attachment before it reaches this port.
pub trait SourceStore: FileStore {
    /// Check ownership, reserve identity, and reject replays missing sources.
    fn prepare_sourced_files(
        &self,
        request: Request,
        root: FileIdentity,
        targets: Vec<Target>,
        content_id: Option<ContentId>,
    ) -> Result<Admission, StoreFailure>;
    /// Recheck binding, replay tag, manifest, authority and the creation plan.
    fn commit_sourced_files(
        &self,
        request: Request,
        plan: CommitPlan,
        manifest: Manifest,
        sources: SealedSources,
        metainfo: Option<MetainfoBytes>,
    ) -> Result<Receipt, StoreFailure>;
    /// Check the replacement owner, count and tag, even on replay.
    /// None is an explicit clear that still needs this entry point.
    fn prepare_trackers(
        &self,
        request: Request,
        batch: Option<Arc<SealedSources>>,
    ) -> Result<Admission, StoreFailure>;
    /// Recheck admission, replace the encrypted batch and record its
    /// command in one transaction. Preserve the original add identity.
    fn commit_trackers(
        &self,
        request: Request,
        plan: CommitPlan,
        batch: Option<Arc<SealedSources>>,
    ) -> Result<Receipt, StoreFailure>;
    /// Compare immutable replay evidence under current authority. A released
    /// task retains only this evidence and no longer has any envelopes.
    fn verify_source_replay(
        &self,
        scope: Scope,
        binding: SourceBinding,
        tag: &[u8; 32],
        roles: &[(SourceKind, u16)],
    ) -> Result<(), StoreFailure>;
    /// Return sealed data for an authorized task with a live claim.
    /// Released tasks return None. This port does not grant discovery.
    fn load_sources(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<Option<SealedSources>, StoreFailure>;
}
