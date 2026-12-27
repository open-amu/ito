//! Exit transactions combine independent process evidence with custody.
//! No other checkpoint transaction may consume these exceptions.

use super::{Checkpoint, CheckpointStore, SessionExit};
use crate::{
    files::{DrainLease, FileRoot, Manifest, Payload, PayloadLease, PayloadRoot, WriteLease},
    store::{CommitPlan, History, StoreFailure},
};
use alloc::vec::Vec;
use ito_domain::{Selection, Task};

/// Additional in-process settlement paths. Ordinary control, release and
/// restart transactions must not accept an unconfirmed selection as proof.
pub trait SessionExitStore: CheckpointStore {
    /// Resolve only the previously confirmed files. Reserve the layout
    /// before reading. Never use the abandoned proposal as a read grant.
    fn exit_group(
        &self,
        history: History,
        task: &Task,
        exit: &SessionExit,
    ) -> Result<(Selection, Manifest, Vec<Payload>), StoreFailure>;

    /// Load the exact compatible seal after reserving picker space.
    fn exit_checkpoint(
        &self,
        history: History,
        task: &Task,
        exit: &SessionExit,
    ) -> Result<Option<Checkpoint>, StoreFailure>;

    /// Under fresh pins, retire the old session and grant a new execution.
    /// Reread the task after any uncertain commit. Never repeat a create.
    fn restart_after_exit<F: PayloadRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        exit: SessionExit,
        lease: &WriteLease<F>,
        pins: &PayloadLease<F>,
        content_id: Option<crate::sources::ContentId>,
    ) -> Result<(), StoreFailure>;

    /// Retire a removed writer or unanswered creation while holding the exclusive
    /// drain. Release no other claim. Recheck the tombstone on uncertainty.
    fn release_after_exit<F: FileRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        exit: SessionExit,
        lease: &DrainLease<F>,
    ) -> Result<bool, StoreFailure>;
}
