//! Only a recorded restart edge may rebuild an inherited barrier. This
//! reconstruction grants neither file access nor a new create call.

use super::super::{Desired, Phase, Task, Writers, selection::Head};
use super::State;
use crate::{CreateAttempt, DomainError, Download, ExecutionId, Generation, ManifestId, Revision};

impl Task {
    /// Reconstruct the grant after checking its previous-generation link.
    /// The new selection version is local to the new execution.
    pub fn rebuild_restart(
        download: Download,
        attempt: CreateAttempt,
        revision: Revision,
        manifest_id: ManifestId,
        source: ExecutionId,
        intent: Desired,
    ) -> Result<Self, DomainError> {
        let owner = attempt.execution;
        if owner.generation == Generation::FIRST
            || source == owner.id
            || revision.get() <= attempt.number.get()
        {
            return Err(DomainError::StaleExecution);
        }
        if intent == Desired::Removed {
            return Err(DomainError::InvalidIntentHistory);
        }
        Ok(Self {
            writers: Writers::new(owner).dispatch(attempt.number)?,
            selection: Some(Head::restart(manifest_id)),
            phase: Phase::Claimed(intent),
            checkpoint: State::Inherited(source),
            revision,
            ..Self::new(owner.task, owner.id, owner.session, download)
        })
    }
}
