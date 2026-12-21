//! Only a normal bound writer may change priorities. A selection key orders
//! requests, while its confirmation is a separate, revocable observation.

use super::{Creation, Desired, DomainError, Task};
use crate::{Binding, ControlVersion, Revision, Selection, SelectionKey, SelectionVersion, TaskId};

/// Compact status for task snapshots. The potentially large manifest and
/// member set are loaded separately only by selection operations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SelectionStatus {
    /// Keep the payload barrier closed.
    Pending(SelectionKey),
    /// Exact priority readback accepted. This alone is not a read permit.
    Confirmed(SelectionKey),
}

impl SelectionStatus {
    /// Stable key independent of the latest observation.
    pub const fn key(self) -> SelectionKey {
        match self {
            Self::Pending(key) | Self::Confirmed(key) => key,
        }
    }
}

impl Task {
    /// No selection exists during metadata discovery or for ordinary downloads.
    pub fn selection(&self) -> Option<SelectionStatus> {
        self.selection
    }

    /// Accept a new choice without resuming a paused writer. Serialize
    /// requests until the earlier choice has a confirmed priority readback.
    pub fn select(
        &self,
        task: TaskId,
        expected: ControlVersion,
        choice: &Selection,
    ) -> Result<Self, DomainError> {
        self.check_command(task, expected)?;
        if self.is_frozen() || !matches!(self.creation(), Creation::Bound(..)) {
            return Err(DomainError::NotReady);
        }
        let key = choice.key();
        let required = match self.selection {
            None => SelectionVersion::INITIAL,
            Some(SelectionStatus::Pending(_)) => return Err(DomainError::NotReady),
            Some(SelectionStatus::Confirmed(old)) => {
                if old.manifest_id != key.manifest_id {
                    return Err(DomainError::ManifestChanged);
                }
                if old == key {
                    return Err(DomainError::UnchangedIntent);
                }
                old.selection_version.next()?
            }
        };
        if key.selection_version != required {
            return Err(DomainError::SelectionConflict);
        }
        Ok(Self {
            selection: Some(SelectionStatus::Pending(key)),
            control_version: expected.next().ok_or(DomainError::VersionExhausted)?,
            ..self.next_revision()?
        })
    }

    /// An already matched action may finish after removal, restore or
    /// quarantine. Retire the action without reopening its payload barrier.
    pub fn confirm_selection(
        &self,
        binding: Binding,
        confirmed: &crate::ConfirmedSelection<'_>,
    ) -> Result<Option<Self>, DomainError> {
        if !self.writers.contains(binding) {
            return Err(DomainError::StaleExecution);
        }
        let key = confirmed.selection().key();
        if self.selection != Some(SelectionStatus::Pending(key))
            || self.desired() == Desired::Removed
            || self.is_frozen()
        {
            return Ok(None);
        }
        Ok(Some(Self {
            selection: Some(SelectionStatus::Confirmed(key)),
            ..self.next_revision()?
        }))
    }

    /// Reconstruct a bounded summary after rebuilding intent and progress.
    /// Each accepted choice already advanced both versions through intent.
    /// Each exact readback contributes only one additional revision.
    pub fn rebuild_selection(
        mut self,
        status: SelectionStatus,
        confirmations: u64,
        verified_cycles: u64,
    ) -> Result<Self, DomainError> {
        let version = status.key().selection_version.get();
        let confirmed = matches!(status, SelectionStatus::Confirmed(_));
        if self.selection.is_some()
            || !self.writers.bindings().any(|b| Some(b.attempt.number)==self.last_attempt())
            || version >= self.control_version.get()
            || confirmations < version - u64::from(!confirmed)
            // A restored choice can only be confirmed again once its hold was verified.
            || confirmations.saturating_sub(version) > verified_cycles
            || (self.frozen_after_restore() && confirmed)
        {
            return Err(DomainError::InvalidSelection);
        }
        self.revision = self
            .revision
            .get()
            .checked_add(confirmations)
            .and_then(Revision::new)
            .ok_or(DomainError::VersionExhausted)?;
        self.selection = Some(status);
        Ok(self)
    }
}
