//! Only independently authenticated outer metainfo may add a second batch.
//! An info dictionary obtained over BEP 9 carries no such authority.

use alloc::boxed::Box;
use ito_domain::{Binding, FileManifest, ManifestId, SourceId, Task, TaskId};

use super::{SealedSources, SourceBinding, SourceKind, SourceStore};
use crate::{
    acceptance::Scope,
    files::{FileIdentity, MAX_SLOTS},
    store::{CommitPlan, MetadataGuard, ProfileId, StoreFailure},
};

/// The host has verified both the original source identity and this layout
/// against the writer. No selection or discovery grant is implied.
///
/// ```
/// use ito_ports::sources::MetadataInput;
/// fn slots(input: &MetadataInput) -> usize { input.manifest().slot_count() }
/// ```
/// ```compile_fail
/// use ito_ports::sources::MetadataInput;
/// fn slots(input: &MetadataInput) -> usize { input.manifest().slot_count() }
/// fn change(input: &mut MetadataInput) { input.binding = input.binding(); }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MetadataInput {
    binding: Binding,
    source: SourceId,
    manifest: FileManifest,
}

impl MetadataInput {
    /// Apply the same bounds as selection before exchanging the layout.
    pub fn new(
        binding: Binding,
        source: SourceId,
        manifest: FileManifest,
    ) -> Result<Self, StoreFailure> {
        if manifest.slot_count() > MAX_SLOTS || manifest.manifest_id().get() > i64::MAX as u64 {
            return Err(StoreFailure::OutOfRange);
        }
        Ok(Self {
            binding,
            source,
            manifest,
        })
    }

    /// Writer that supplied the verified layout.
    pub fn binding(&self) -> Binding {
        self.binding
    }

    /// Stable credential owner across changes of writer.
    pub fn owner(&self, profile: ProfileId) -> SourceBinding {
        SourceBinding {
            profile,
            task: self.binding.attempt.execution.task,
            source: self.source,
        }
    }

    /// Canonical content mapping, independent of file selection.
    pub fn manifest(&self) -> &FileManifest {
        &self.manifest
    }
}

/// A separate, manifest-bound credential set. An explicit peer is a magnet
/// input and cannot be introduced by outer metainfo.
///
/// ```
/// use ito_ports::sources::SealedMetadata;
/// fn count(metadata: &SealedMetadata) -> usize { metadata.sources().entries().len() }
/// ```
/// ```compile_fail
/// use ito_ports::sources::SealedMetadata;
/// fn count(metadata: &SealedMetadata) -> usize { metadata.sources().entries().len() }
/// fn change(metadata: &mut SealedMetadata) { metadata.manifest = metadata.manifest_id(); }
/// ```
#[derive(Debug, Eq, PartialEq)]
pub struct SealedMetadata {
    manifest: ManifestId,
    sources: SealedSources,
}

impl SealedMetadata {
    /// Check public shape only. A vault must verify this batch as metadata.
    pub fn new(manifest: ManifestId, sources: SealedSources) -> Option<Self> {
        (manifest.get() <= i64::MAX as u64
            && sources.entries().iter().all(|e| e.kind().in_metadata()))
        .then_some(Self { manifest, sources })
    }

    /// Part of the credential commitment.
    pub fn manifest_id(&self) -> ManifestId {
        self.manifest
    }

    /// Envelopes carry the metadata tag in every authenticated context.
    pub fn sources(&self) -> &SealedSources {
        &self.sources
    }
}

impl SourceKind {
    /// Only protocol fields available on the outer torrent dictionary.
    pub fn in_metadata(self) -> bool {
        match self {
            Self::Tracker | Self::WebSeed | Self::HttpSeed => true,
            Self::ExplicitPeer => false,
        }
    }
}

/// The caller must recheck the keyed tag even on a replay.
pub enum MetadataAdmission {
    /// A supplement already exists, possibly retired.
    Replay,
    /// Seal outside the transaction against this precise snapshot.
    Fresh(Box<Task>),
}

/// A write-once credential attachment. No task projection changes.
/// Recheck all fields against current facts inside the write transaction.
pub type MetadataPlan = CommitPlan<SealedMetadata, MetadataGuard>;

/// The second immutable batch is independent of initial receipt matching.
pub trait MetadataStore: SourceStore {
    /// Check the grant, managed root, writer, claim and any existing layout.
    fn prepare_metadata(
        &self,
        scope: Scope,
        root: FileIdentity,
        input: &MetadataInput,
    ) -> Result<MetadataAdmission, StoreFailure>;

    /// Recheck authority and compare the immutable replay evidence after
    /// the credential call. Release may already have erased every envelope.
    fn verify_metadata_replay(
        &self,
        scope: Scope,
        root: FileIdentity,
        input: &MetadataInput,
        tag: &[u8; 32],
        roles: &[(SourceKind, u16)],
    ) -> Result<(), StoreFailure>;

    /// Resolve a competing submission by comparing the same credentials.
    /// Replay the original inputs after an unknown commit.
    fn commit_metadata_sources(&self, plan: MetadataPlan) -> Result<(), StoreFailure>;

    /// Return live envelopes only for the current authorization and owner.
    fn load_metadata_sources(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<Option<SealedMetadata>, StoreFailure>;
}
