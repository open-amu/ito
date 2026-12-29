//! Only a recorded restart edge may rebuild an inherited barrier. This
//! reconstruction grants neither file access nor a new create call.

use super::super::{Desired, Phase, Task, Writers, selection::Head};
use super::State;
use crate::{
    CreateAttempt, DomainError, Download, ExecutionId, Generation, ManifestId, Revision,
    SelectionProgress, SelectionVersion,
};

impl Task {
    /// Restore a result after rebuilding selection history and any local
    /// checkpoint. This adds no revision. Storage independently checks
    /// the original handoff or the exact seal and bitmap.
    pub fn rebuild_selection_progress(
        mut self,
        progress: SelectionProgress,
        selection: Option<SelectionVersion>,
    ) -> Result<Self, DomainError> {
        let invalid = DomainError::InvalidSelection;
        let latest = self.latest_selection().ok_or(invalid)?.selection_version;
        let effective = self.selection().map(|choice| choice.key());
        let inherited = latest == SelectionVersion::INITIAL && effective.is_some();
        self.checkpoint = match (self.checkpoint, selection) {
            (
                State::Sealed {
                    serial,
                    progress: None,
                },
                Some(version),
            ) if version.get() <= latest.get()
                && self
                    .confirmed_selection()
                    .or(effective)
                    .is_none_or(|key| version.get() <= key.selection_version.get()) =>
            {
                State::Sealed {
                    serial,
                    progress: Some((progress, version)),
                }
            }
            (State::Inherited(source, None), None) if inherited => {
                State::Inherited(source, Some(progress))
            }
            (State::Retired(None), None)
                if inherited && (self.inherited_selection() || self.last_attempt().is_some()) =>
            {
                State::Retired(Some(progress))
            }
            _ => return Err(invalid),
        };
        Ok(self)
    }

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
            checkpoint: State::Inherited(source, None),
            revision,
            ..Self::new(owner.task, owner.id, owner.session, download)
        })
    }
}
