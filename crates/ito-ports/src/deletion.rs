//! Removal and deletion share the stop obligations. Only an exact confirmed
//! inventory grants work on user data after release. Never keep raw names.

use crate::{
    acceptance::{AcceptanceStore, Receipt, Request, Scope},
    files::{DrainLease, FileIdentity, FileRoot, Manifest, Payload},
    store::{CommitPlan, History, StoreFailure},
};
use alloc::vec::Vec;
use core::num::NonZeroU64;
use ito_domain::{ExecutionId, FileId, Task, TaskId};

/// Positive durable cursor. The cursor grants no authority.
///
/// ```
/// use ito_ports::deletion::DeletionId;
/// assert!(DeletionId::new(0).is_none());
/// ```
/// ```compile_fail
/// use ito_ports::deletion::DeletionId;
/// let _ = DeletionId(core::num::NonZeroU64::MIN);
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct DeletionId(NonZeroU64);

impl DeletionId {
    /// Decode a positive SQLite integer.
    pub fn new(raw: u64) -> Option<Self> {
        NonZeroU64::new(raw)
            .filter(|n| i64::try_from(n.get()).is_ok())
            .map(Self)
    }
    /// Original storage cursor.
    pub fn get(self) -> u64 {
        self.0.get()
    }
}

/// Only a confirmed saved member or a recognized part of a managed
/// support group can be isolated. The adapter checks the original stamps.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DeletionMember {
    /// One visible allocation, even if later deselected.
    Payload {
        /// Position in the task's verified layout.
        file: FileId,
        /// Immutable logical reservation.
        claim: FileIdentity,
        /// Physical identity at confirmation.
        identity: FileIdentity,
        /// Registered physical parent.
        parent: FileIdentity,
        /// An additional rejection check against a replacement.
        inode: Option<core::num::NonZeroU128>,
        /// Ordered SHA-256 digests of exact allocated ancestor components.
        folders: Vec<[u8; 32]>,
        /// SHA-256 of the allocated leaf.
        leaf: [u8; 32],
    },
    /// Recognized support file in the original manifest.
    Internal {
        /// Zero-based position. Never a user-provided path.
        index: usize,
    },
}

/// Public reference without a spelling or token.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeletionKey {
    /// Original payload.
    Payload(FileId),
    /// Support file index.
    Internal(usize),
}
impl DeletionMember {
    /// Report the outcome without reconstructing a released name.
    pub fn key(&self) -> DeletionKey {
        match self {
            Self::Payload { file, .. } => DeletionKey::Payload(*file),
            Self::Internal { index } => DeletionKey::Internal(*index),
        }
    }
}

/// Durable stage of one independent cleanup. Pending and Isolated are
/// retryable only before issue or after a proven refusal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeletionPhase {
    /// Await release and exclusive custody.
    Pending,
    /// One rename was granted. A missing reply requires inspection.
    Isolating,
    /// Only the original object in private quarantine can be erased.
    Isolated,
    /// One erase was granted. A missing reply requires inspection.
    Erasing,
    /// Removal and absence confirmed.
    Removed,
    /// Unrecognized or conflicting member. Leave it untouched.
    Skipped,
    /// The original result could not be established. Never issue again.
    Unknown,
}

/// Inspection under a fresh exclusive drain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeletionLocation {
    /// Only the original name exists and matches.
    Original,
    /// Only the reserved isolation name exists and matches.
    Isolated,
    /// Both names absent. This alone never proves who removed a file.
    Absent,
    /// Changed identity, multiple links, ambiguous or unrecognized names.
    Conflict,
}

/// One durable action. Compare the whole record to prevent late evidence
/// from settling a later grant even after a temporary refusal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeletionRecord {
    /// Never issue a right in a restored history.
    pub history: History,
    /// Original task.
    pub task: TaskId,
    /// Exact released generation.
    pub execution: ExecutionId,
    /// Unique work cursor.
    pub number: DeletionId,
    /// Starts at one and increments per transition.
    pub revision: u64,
    /// Immutable authorized object.
    pub member: DeletionMember,
    /// Latest committed evidence.
    pub phase: DeletionPhase,
}

/// Cleanup never grants a change of task intent.
pub type DeletionPlan = CommitPlan<DeletionRecord, ()>;

/// One removal receipt and the complete reviewed set are indivisible.
/// Recheck caller before replay and exact ownership before an effect.
pub trait DeletionStore: AcceptanceStore {
    /// Original root and all named allocations, including deselected members,
    /// in file order from the same authorized snapshot.
    fn deletion_review(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<(Task, FileIdentity, Vec<Payload>), StoreFailure>;
    /// Revalidate the removal, claim and complete inventory atomically.
    /// Bound all fields before retaining anything from the borrowed review.
    fn commit_deletion(
        &self,
        request: Request,
        plan: CommitPlan,
        files: &[Payload],
    ) -> Result<Receipt, StoreFailure>;
    /// Include terminal results after release without exposing file names.
    fn deletion_status(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<Vec<(DeletionKey, DeletionPhase)>, StoreFailure>;
    /// Next nonterminal item strictly after this cursor. Never emit before release.
    fn next_deletion(
        &self,
        history: History,
        after: Option<DeletionId>,
    ) -> Result<Option<(DeletionRecord, Manifest)>, StoreFailure>;
    /// Compare all evidence under fresh exclusive custody. On failure
    /// inspect the recorded phase again, never repeat a lost action.
    fn commit_cleanup<F: FileRoot>(
        &self,
        history: History,
        plan: DeletionPlan,
        lease: &DrainLease<F>,
    ) -> Result<(), StoreFailure>;
}

/// Use a fresh exclusive drain after release. No discovery result grants
/// permission to touch the file without another exact identity check.
pub trait DeletionFiles: FileRoot {
    /// Resolve both names independently against the original manifest.
    fn deletion_location(
        &self,
        drain: &Self::Drain,
        base: &Manifest,
        member: &DeletionMember,
    ) -> Result<DeletionLocation, StoreFailure>;
    /// Isolate without replacement. Busy means certainly not attempted.
    fn isolate(
        &self,
        drain: &Self::Drain,
        base: &Manifest,
        member: &DeletionMember,
    ) -> Result<(), StoreFailure>;
    /// Remove the verified private object only. Busy requires no effect.
    fn erase(
        &self,
        drain: &Self::Drain,
        base: &Manifest,
        member: &DeletionMember,
    ) -> Result<(), StoreFailure>;
}
