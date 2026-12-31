//! Retirement hands custody to an unsent execution. It never carries over
//! readback, pause observations or the predecessor's picker.

use super::super::{Creation, Desired, Phase, Task, Writers, selection::Head};
use super::State;
use crate::{
    Binding, ControlEffect, DomainError, Download, Execution, Generation, ManifestId, Revision,
};

/// What the final writer observation permits carrying into an unsent task.
/// The retirement transaction independently checks the closure or exit proof.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetirementCompletion {
    /// Keep a seal for a confirmed choice or its inherited default, even
    /// while the next writer has yet to read back that default.
    Preserve,
    /// Discard the result after an unsealed closure or a contradicted scan.
    Discard,
}

impl Task {
    /// This installed picker lacks the user's pause observation for a seal.
    /// Retirement still needs its own pause fence and proof that no grant
    /// is outstanding. An interrupted recheck has a separate pause rule.
    pub fn awaiting_pause_at_retirement(&self, binding: Binding) -> bool {
        !self.rechecking()
            && matches!(self.selection(), Some(super::SelectionStatus::Confirmed(_)))
            && self.binding_action(binding) == Some(ControlEffect::Pause)
    }

    /// Propose a new owner without authorizing a create. The store must
    /// verify closure or independent exit and exclusive custody at commit.
    /// Reread after a conflict. Removed tasks must use release instead.
    pub fn retire(
        &self,
        next: Execution,
        completion: RetirementCompletion,
    ) -> Result<Self, DomainError> {
        if self.is_frozen() || self.desired() == Desired::Removed {
            return Err(DomainError::NotReady);
        }
        match self.creation() {
            Creation::Bound(..) | Creation::Uncertain(_) => {}
            Creation::Ready
            | Creation::Rejected(..)
            | Creation::Dispatching(_)
            | Creation::Superseded
            | Creation::Quarantined { .. } => return Err(DomainError::NotReady),
        }
        let previous = self.execution();
        if next.task != previous.task
            || next.id == previous.id
            || next.session.instance != previous.session.instance
            || next.session.epoch.get() <= previous.session.epoch.get()
            || previous.generation.get().checked_add(1) != Some(next.generation.get())
        {
            return Err(DomainError::StaleExecution);
        }
        let manifest = self.selection().map(|status| status.key().manifest_id);
        // An explicit request clears the inherited result in after_choice.
        // A local seal still needs confirmation of its exact version.
        let carried = match completion {
            RetirementCompletion::Preserve
                if self.rechecking()
                    || matches!(self.selection(), Some(super::SelectionStatus::Confirmed(_))) =>
            {
                self.progress()
            }
            RetirementCompletion::Preserve | RetirementCompletion::Discard => None,
        };
        Ok(Self {
            checkpoint: State::Retired(carried),
            recheck: if self.recheck_requested() {
                super::super::Recheck::Queued
            } else {
                super::super::Recheck::Idle
            },
            control_version: self.control_version,
            ..Self::rebuild_retirement(
                self.download,
                next,
                self.next_revision()?.revision,
                self.desired(),
                manifest,
            )?
        })
    }

    /// Rebuild the unsent successor of a validated retirement edge. A
    /// retained choice awaits new priorities, even when the old writer had
    /// confirmed it. Rebuild intent from the stored control version next.
    pub fn rebuild_retirement(
        download: Download,
        owner: Execution,
        revision: Revision,
        intent: Desired,
        manifest: Option<ManifestId>,
    ) -> Result<Self, DomainError> {
        if owner.generation == Generation::FIRST || revision.get() <= owner.generation.get() {
            return Err(DomainError::StaleExecution);
        }
        if intent == Desired::Removed {
            return Err(DomainError::InvalidIntentHistory);
        }
        Ok(Self {
            writers: Writers::new(owner),
            selection: manifest.map(Head::retired),
            phase: Phase::Claimed(intent),
            checkpoint: State::Retired(None),
            revision,
            ..Self::new(owner.task, owner.id, owner.session, download)
        })
    }

    /// This execution has no predecessor bitmap to trust. Until the
    /// first seal, verify the entire inherited choice on the new picker.
    pub fn needs_full_recheck(&self) -> bool {
        matches!(self.checkpoint, State::Retired(_))
    }
}
