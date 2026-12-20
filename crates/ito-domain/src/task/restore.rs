//! A backup cannot prove which external actions ran after its snapshot.

use super::{Task, TransitionError};
use crate::Binding;

impl Task {
    /// Mark an execution inherited from a restored backup. The original facts
    /// remain available for inventory and removal. A new delivery is unsafe
    /// until an independent investigation accounts for the lost history.
    pub fn freeze_after_restore(&self) -> Result<Self, TransitionError> {
        if self.released {
            return Err(TransitionError::NotReady);
        }
        if self.frozen_after_restore {
            return Ok(self.clone());
        }
        let mut next = self.next_revision()?;
        next.frozen_after_restore = true;
        Ok(next)
    }

    /// This execution was inherited from a backup with an unknown future.
    pub fn frozen_after_restore(&self) -> bool {
        self.frozen_after_restore
    }

    /// Clear only the backup hold. Storage must verify the complete profile
    /// survey in the same transaction. Conflicting writers stay quarantined.
    pub fn verify_restore(&self, paused: &[Binding]) -> Result<Self, TransitionError> {
        if !self.frozen_after_restore {
            return Err(TransitionError::NotReady);
        }
        let mut verified = self.next_revision()?;
        verified.load_paused(paused)?;
        verified.frozen_after_restore = false;
        Ok(verified)
    }
}
