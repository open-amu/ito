//! Restart requires a pinned file group and its exact historical evidence.
//! Budget discovery alone never grants access to either.

use super::{Checkpoint, MeterBaseline};
use crate::{
    control::SelectionControlStore,
    files::{FileStore, Manifest, Payload, PayloadLease, PayloadRoot, WriteLease},
    store::{CommitPlan, History, StoreFailure},
};
use alloc::vec::Vec;
use ito_domain::{ExecutionId, Selection, Task};

/// Immutable dimensions for reserving layout space before materializing
/// either the current file group or its inherited predecessor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GroupSize {
    /// Number of auxiliary files in the execution's base manifest.
    pub target_count: usize,
    /// Number of content slots, including padding and unselected files.
    pub slot_count: usize,
}

/// Profile-local checkpoint operations. Only a fresh exclusive write pin can
/// retire a stopped in-process writer and authorize a new create.
pub trait CheckpointStore: FileStore + SelectionControlStore {
    /// Read only fixed-width metadata. This grants no file rights.
    /// Recheck the dimensions against [Self::group] before using its layout.
    fn group_size(&self, history: History, task: &Task) -> Result<GroupSize, StoreFailure>;
    /// Resolve the current confirmed group or the original group for
    /// interrupted inheritance. A known binding may still await metadata.
    /// An unbound grant requires proof of non-execution. Neither snapshot
    /// can authorize dispatch or end-user reads.
    /// Do not decode picker bitmaps until the caller reserves space for them.
    fn group(
        &self,
        history: History,
        task: &Task,
    ) -> Result<(Selection, Manifest, Vec<Payload>), StoreFailure>;
    /// Last usable snapshot for this binding and confirmed selection.
    /// A corrupt latest copy can fall back only to a compatible older one.
    fn checkpoint(&self, history: History, task: &Task)
    -> Result<Option<Checkpoint>, StoreFailure>;
    /// Resolve files for an exclusive replacement after the original session
    /// has exited. An adapter may allow inspection of a retired writer's
    /// pause or resume if a sealed checkpoint exists. This grants no file
    /// access, capture, publication or control rights.
    fn restart_group(
        &self,
        history: History,
        task: &Task,
    ) -> Result<(Selection, Manifest, Vec<Payload>), StoreFailure> {
        self.group(history, task)
    }
    /// Load only an existing restart candidate. A prior pause or resume may
    /// still await its reply. The restart transaction must recheck its exact
    /// scope and serial under fresh exclusive pins before granting a writer.
    fn restart_checkpoint(
        &self,
        history: History,
        task: &Task,
    ) -> Result<Option<Checkpoint>, StoreFailure> {
        self.checkpoint(history, task)
    }
    /// Recover only the counter baseline across selection changes. A new
    /// execution without a sample inherits the original binding's totals.
    /// Only the latest intact sample may carry a drained fence, and only
    /// until the original binding acquires a new resume send right.
    fn baseline(
        &self,
        history: History,
        task: &Task,
    ) -> Result<Option<MeterBaseline>, StoreFailure>;
    /// Original snapshot linked by the restart. This never authorizes transfer.
    fn candidates(&self, history: History, task: &Task) -> Result<Checkpoint, StoreFailure>;
    /// Compare all active facts and persist the checkpoint with its event.
    /// On an unknown outcome reread before retrying.
    fn save_checkpoint(&self, history: History, plan: CommitPlan) -> Result<(), StoreFailure>;
    /// Next ID from the durable allocator. A concurrent grant invalidates it.
    fn next_execution(&self, history: History) -> Result<ExecutionId, StoreFailure>;
    /// Transfer the claim and commit the replacement create grant atomically.
    /// On any error do not call the driver. Inspect an ambiguous grant.
    fn restart<F: PayloadRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        lease: &WriteLease<F>,
        pins: &PayloadLease<F>,
        content_id: Option<crate::sources::ContentId>,
    ) -> Result<(), StoreFailure>;
}
