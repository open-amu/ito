//! These transitions require additional storage authority and cannot use the public delivery commit.

use super::{CommitPlan, Write};
use ito_domain::{Binding, Task, TransitionError};

impl CommitPlan {
    /// Freeze this execution exactly once, as part of activating a backup.
    /// The adapter must reject this write outside that transaction.
    pub fn restore_hold(current: &Task) -> Result<Option<Self>, TransitionError> {
        if current.frozen_after_restore() {
            return Ok(None);
        }
        Ok(Some(Self::update(
            current,
            current.freeze_after_restore()?,
            Write::RestoreHold,
        )))
    }

    /// Clear the backup hold only as part of a verified, profile-wide inventory.
    pub fn restore_verified(current: &Task, paused: &[Binding]) -> Result<Self, TransitionError> {
        Ok(Self::update(
            current,
            current.verify_restore(paused)?,
            Write::RestoreVerified,
        ))
    }

    /// Persist a correlated pause or resume acknowledgment.
    pub fn observed_pause(
        current: &Task,
        binding: Binding,
        paused: bool,
    ) -> Result<Self, TransitionError> {
        Ok(Self::update(
            current,
            current.observed_pause(binding, paused)?,
            Write::ObservedPause(binding, paused),
        ))
    }

    /// Propose relinquishing the output. Storage must prove it is drained.
    pub fn release(current: &Task) -> Result<Self, TransitionError> {
        Ok(Self::update(current, current.release()?, Write::Release))
    }
}
