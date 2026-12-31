//! Snapshots and replay expose the same public facts without backend identities.

use core::num::NonZeroU64;

use ito_domain::{
    ControlVersion, Creation, Desired, Revision, SelectionProgress, SelectionStatus, Task, TaskId,
};

/// Delivery visible to a client. A frozen projection can still have a binding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CreationStage {
    /// Awaiting dispatch.
    Ready,
    /// A call was committed and may still be in progress.
    Dispatching,
    /// The call is unresolved. A released tombstone needs no further inventory.
    Uncertain,
    /// A writer was verified.
    Bound,
    /// The driver refused this delivery.
    Rejected,
    /// Removal prevented further dispatch.
    Superseded,
    /// Evidence for the current delivery conflicts.
    Quarantined,
}

impl From<Creation> for CreationStage {
    fn from(creation: Creation) -> Self {
        match creation {
            Creation::Ready => Self::Ready,
            Creation::Dispatching(_) => Self::Dispatching,
            Creation::Uncertain(_) => Self::Uncertain,
            Creation::Bound(..) => Self::Bound,
            Creation::Rejected(..) => Self::Rejected,
            Creation::Superseded => Self::Superseded,
            Creation::Quarantined { .. } => Self::Quarantined,
        }
    }
}

/// Public observation only. Never use a projection as a write capability.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Projection {
    /// Position of this revision in the profile log.
    pub sequence: NonZeroU64,
    /// Stable task identity within this history.
    pub task: TaskId,
    /// Last accepted user intent version.
    pub control_version: ControlVersion,
    /// Monotonic projection revision, including backend observations.
    pub revision: Revision,
    /// A removed task remains a tombstone for all later revisions.
    pub desired: Desired,
    /// Public stage without the underlying driver's identifiers.
    pub creation: CreationStage,
    /// Highest accepted choice, including rejected requests. A later choice
    /// must advance this version even when the effective set rolled back.
    pub latest_selection: Option<ito_domain::SelectionKey>,
    /// Effective content and its confirmation as of this revision.
    /// A missing selection grants no payload access.
    pub selection: Option<SelectionStatus>,
    /// Last sealed result covering this selection. None means unknown.
    /// This historical fact cannot grant a read or replace a recheck.
    pub progress: Option<SelectionProgress>,
    /// Only on the revision that declined this version. An older choice
    /// may remain effective, including after backup verification.
    pub selection_rejection: Option<(
        ito_domain::SelectionVersion,
        crate::store::SelectionRejection,
    )>,
    /// Dispatch is blocked by restore or contradictory evidence.
    pub frozen: bool,
    /// A requested check still lacks a complete result.
    pub recheck_requested: bool,
    /// All known writers have confirmed pause.
    pub paused: bool,
    /// The original output reservation was released.
    pub released: bool,
}

impl Projection {
    /// Completion of the last known progress for the current selection.
    pub fn completion(&self) -> Option<ito_domain::Completion> {
        self.progress.map(SelectionProgress::completion)
    }

    /// Strip private data from a verified task at its last committed sequence.
    pub fn from_task(task: &Task, sequence: NonZeroU64) -> Self {
        Self {
            sequence,
            task: task.execution().task,
            control_version: task.control_version(),
            revision: task.revision(),
            desired: task.desired(),
            creation: task.creation().into(),
            latest_selection: task.latest_selection(),
            selection: task.selection(),
            progress: task.progress(),
            selection_rejection: None,
            frozen: task.is_frozen(),
            recheck_requested: task.recheck_requested(),
            paused: task.writers().all_paused(),
            released: task.is_released(),
        }
    }
}
