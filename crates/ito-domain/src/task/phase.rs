//! Output ownership and writer conflicts are independent. Discovery after
//! release must preserve the tombstone while re-establishing the stop duty.

use super::{Creation, Desired, DomainError, Task};
use crate::Binding;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Phase {
    Claimed(Desired),
    Released,
}

impl Phase {
    pub(super) fn desired(self) -> Desired {
        match self {
            Self::Claimed(desired) => desired,
            Self::Released => Desired::Removed,
        }
    }
}

impl Task {
    /// The removed task is a tombstone and no longer owns its output.
    pub fn is_released(&self) -> bool {
        self.phase == Phase::Released
    }

    /// A frozen task cannot dispatch another create, open reads or transfer
    /// its output. A clear result alone does not establish file safety.
    pub fn is_frozen(&self) -> bool {
        self.frozen_after_restore() || self.writers.has_conflict()
    }

    /// A candidate for release still requires a transactional check of the
    /// claim, outstanding effects and all child handle lifetimes.
    pub fn release(&self) -> Result<Self, DomainError> {
        if self.writers.has_conflict() {
            return Err(DomainError::NotReady);
        }
        self.release_projection()
    }

    /// End custody of the exact unanswered create after independent proof
    /// of exit. Its original outcome stays unknown even on the tombstone.
    pub fn release_after_exit(&self, attempt: crate::CreateAttempt) -> Result<Self, DomainError> {
        self.check_execution(attempt.execution)?;
        if self.phase != Phase::Claimed(Desired::Removed)
            || self.is_frozen()
            || self.creation() != Creation::Uncertain(attempt.number)
        {
            return Err(DomainError::NotReady);
        }
        self.released()
    }

    // A new release also needs an unfrozen snapshot. A recorded release
    // can predate a conflict, but cannot predate a still-pending delivery.
    pub(super) fn release_projection(&self) -> Result<Self, DomainError> {
        if self.phase != Phase::Claimed(Desired::Removed)
            || self.frozen_after_restore()
            || !matches!(
                self.creation(),
                Creation::Superseded
                    | Creation::Rejected(..)
                    | Creation::Bound(..)
                    | Creation::Quarantined { .. }
            )
        {
            return Err(DomainError::NotReady);
        }
        self.released()
    }

    fn released(&self) -> Result<Self, DomainError> {
        Ok(Self {
            phase: Phase::Released,
            ..self.next_revision()?
        })
    }

    /// Mark an execution inherited from a restored backup. The original facts
    /// remain available for inventory and removal. A new delivery is unsafe
    /// until an independent investigation accounts for the lost history.
    pub fn freeze_after_restore(&self) -> Result<Self, DomainError> {
        if self.is_released() {
            return Err(DomainError::NotReady);
        }
        if self.frozen_after_restore() {
            return Ok(self.clone());
        }
        let mut next = self.next_revision()?;
        next.writers.inherit();
        // A restored database cannot attest to priorities in the live backend.
        next.selection = self.selection.map(super::selection::Head::inherit);
        Ok(next)
    }

    /// This execution was inherited from a backup with an unknown future.
    pub fn frozen_after_restore(&self) -> bool {
        self.writers.inherited()
    }

    /// Clear only the backup hold. Storage must verify the complete profile
    /// survey in the same transaction. Conflicting writers stay quarantined.
    pub fn verify_restore(&self, paused: &[Binding]) -> Result<Self, DomainError> {
        if !self.frozen_after_restore() {
            return Err(DomainError::NotReady);
        }
        let mut verified = self.next_revision()?;
        verified.writers.verify(paused)?;
        Ok(verified)
    }
}
