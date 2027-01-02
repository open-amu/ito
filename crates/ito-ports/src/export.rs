//! Each destination has a separate history. No external name enters storage.

pub use crate::store::ExportGuard;
use crate::{
    acceptance::Scope,
    files::FileIdentity,
    playback::{PlaybackGrant, PlaybackStore},
    store::{CommitPlan, History, StoreFailure},
};
use ito_domain::{ControlVersion, FileId, TaskId};

/// Lifetime destination budget including ambiguous publications.
pub const MAX_EXPORTS_PER_TASK: usize = 4096;

/// Must still match when a fresh playback grant is obtained.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportSource {
    /// Original task across retirements.
    pub task: TaskId,
    /// File in its immutable layout.
    pub file: FileId,
    /// Publication authority never follows a newer intent.
    pub control_version: ControlVersion,
    /// Physical token, different after replacement.
    pub identity: FileIdentity,
    /// Whole payload only.
    pub length: u64,
}

/// Proof carried across the atomic change of name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportProof {
    /// Unique stamp of this operation.
    pub token: FileIdentity,
    /// Native object number on the pinned volume.
    pub inode: u128,
    /// Verified byte count.
    pub length: u64,
    /// SHA-256 of the exact source bytes.
    pub digest: [u8; 32],
}

/// A one-way journal for one external rename.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportPhase {
    /// Verified private copy. No rename issued.
    Prepared,
    /// Single call granted. After restart only inspect.
    Publishing,
    /// Publication observed. Recheck readability on every use.
    Published,
}

/// Observations under two sibling names, after independent verification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportLocation {
    /// Only staging matches.
    Prepared,
    /// Only the final name matches.
    Published,
    /// Both, neither or a different identity. Preserve all objects.
    Conflict,
}

/// Untrusted storage projection, checked with its grant before use.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportRecord {
    /// Active history at preparation.
    pub history: History,
    /// Original selected payload.
    pub source: ExportSource,
    /// Digest of the destination path.
    pub destination: [u8; 32],
    /// Identity of the pinned parent and volume.
    pub parent: [u8; 32],
    /// Stable identity and contents.
    pub proof: ExportProof,
    /// Last confirmed transition.
    pub phase: ExportPhase,
}

/// Publication never changes task intent.
pub type ExportPlan = CommitPlan<ExportRecord, ExportGuard>;

/// Recheck authority even for historical publications. Never hold a
/// transaction across filesystem operations.
pub trait ExportStore: PlaybackStore {
    /// Resolve a live playback grant against its current physical member.
    fn export_source(
        &self,
        scope: Scope,
        grant: PlaybackGrant,
    ) -> Result<ExportSource, StoreFailure>;
    /// Resolve a retry under the same task and destination.
    fn export_record(
        &self,
        scope: Scope,
        task: TaskId,
        destination: [u8; 32],
    ) -> Result<Option<ExportRecord>, StoreFailure>;
    /// Recheck scope, recovery, predecessor and any required source in one
    /// transaction. A lost acknowledgement requires another lookup.
    fn commit_export(&self, scope: Scope, plan: ExportPlan) -> Result<(), StoreFailure>;
}

/// What the caller can assert about this copy now. Always verify again
/// before opening it later. Neither outcome changes the original download.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportStatus {
    /// Only the published name survived with the original identity and content.
    Published,
    /// Preserve both names. A missing reply or damaged destination is never
    /// permission to replace an existing object. Inspect it separately.
    Conflict,
}

/// Host boundary for a single pinned destination. Keep the original reader
/// until publication is granted. Drop closes all retained handles. A failed
/// stage can leave a private sibling, never reopen it by name alone.
pub trait ExportDestination {
    /// Host errors must preserve an uncertain publication.
    type Error: From<StoreFailure>;

    /// Pinned spelling and physical parent. Neither grants file access.
    fn destination(&self) -> [u8; 32];
    /// Stable identity of the volume and directory.
    fn parent(&self) -> [u8; 32];

    /// Apply the host's refusal budget to one read or one atomic commit only.
    fn store<T>(&self, attempt: impl FnMut() -> Result<T, StoreFailure>) -> Result<T, Self::Error>;

    /// Hold a verified reader for one complete member without scheduling a transfer.
    fn acquire(&self, task: TaskId, file: FileId) -> Result<PlaybackGrant, Self::Error>;

    /// Stream exactly this grant into an exclusive sibling. Close and flush it.
    fn stage(&self, grant: PlaybackGrant) -> Result<ExportProof, Self::Error>;

    /// Recheck the original source on resuming a prepared publication.
    fn recheck(&self, grant: PlaybackGrant) -> Result<(), Self::Error>;

    /// Independently rehash the object and verify both names, checking cancellation.
    fn inspect(&self, proof: &ExportProof) -> Result<ExportLocation, Self::Error>;

    /// Invoke one atomic no-replace rename. Never retry it on error.
    fn publish(&self, proof: &ExportProof, grant: PlaybackGrant) -> Result<(), StoreFailure>;
}
