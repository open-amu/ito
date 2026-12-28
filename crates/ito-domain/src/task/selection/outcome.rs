//! Only a correlated outcome on a live writer may settle a choice.
//! Both terminal paths leave the user command version unchanged.

use super::{Head, SelectionStatus, Stage, Task};
use crate::{Binding, ConfirmedSelection, Desired, DomainError, SelectionKey};

enum Outcome {
    Confirmed,
    Rejected,
}

impl Task {
    /// An already matched action may finish after removal, restore or
    /// quarantine. Retire the action without reopening its payload barrier.
    pub fn confirm_selection(
        &self,
        binding: Binding,
        confirmed: &ConfirmedSelection<'_>,
    ) -> Result<Option<Self>, DomainError> {
        self.resolve_selection(binding, confirmed.selection().key(), Outcome::Confirmed)
    }

    /// Retire a proven refusal or an unsent choice. Never infer refusal
    /// from a timeout or a partial readback. Ignore stale, retired and frozen
    /// choices without advancing either version.
    pub fn reject_selection(
        &self,
        binding: Binding,
        key: SelectionKey,
    ) -> Result<Option<Self>, DomainError> {
        self.resolve_selection(binding, key, Outcome::Rejected)
    }

    fn resolve_selection(
        &self,
        binding: Binding,
        key: SelectionKey,
        outcome: Outcome,
    ) -> Result<Option<Self>, DomainError> {
        if !self.writers.contains(binding) {
            return Err(DomainError::StaleExecution);
        }
        let Some(head) = self.selection else {
            return Ok(None);
        };
        if self.selection() != Some(SelectionStatus::Pending(key))
            || self.desired() == Desired::Removed
            || self.is_frozen()
        {
            return Ok(None);
        }
        if self.rechecking() && self.writers.binding_paused(binding) != Some(true) {
            return Err(DomainError::NotReady);
        }
        let effective = match outcome {
            Outcome::Confirmed => Some(key.selection_version),
            Outcome::Rejected => head.confirmed(),
        };
        Ok(Some(Self {
            checkpoint: if effective.is_none() {
                self.checkpoint.after_choice()
            } else {
                self.checkpoint
            },
            selection: Some(Head {
                stage: Stage::Settled(effective),
                ..head
            }),
            ..self.next_revision()?
        }))
    }
}
