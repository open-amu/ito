//! A contradictory outcome freezes new deliveries without cancelling the
//! obligation to stop every known writer on a removed task.

use alloc::sync::Arc;

use super::{CreateOutcome, Desired, Task, TransitionError};
use crate::{Attempt, Binding, BindingId, CreateAttempt};

/// Obligations that must be committed together while dispatch is frozen.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuarantineAction {
    /// Keep one read-only inventory for this delivery.
    pub attempt: CreateAttempt,
    stops: Option<Arc<[BindingId]>>,
}

impl QuarantineAction {
    /// Ensure a stop for each binding lifetime, without reopening completed stops.
    pub fn stop_targets(&self) -> &[BindingId] {
        self.stops.as_deref().unwrap_or_default()
    }
}

impl Task {
    pub(super) fn quarantine_action(&self, number: Attempt) -> QuarantineAction {
        QuarantineAction {
            attempt: CreateAttempt {
                execution: self.execution(),
                number,
            },
            stops: match self.desired() {
                Desired::Run | Desired::Paused => None,
                Desired::Removed => self.writers.quarantine_stops(),
            },
        }
    }

    /// A conflict freezes dispatch without changing intent. Later evidence can
    /// add a verified writer, but cannot clear the conflict or erase a writer.
    pub fn compare_create_outcome(
        &self,
        attempt: CreateAttempt,
        observed: CreateOutcome,
    ) -> Result<Option<(Self, QuarantineAction)>, TransitionError> {
        self.check_execution(attempt.execution)?;
        let Some(writers) = self.writers.compare_outcome(attempt.number, observed)? else {
            return Ok(None);
        };
        let task = self.with_writers(writers)?;
        let action = task.quarantine_action(attempt.number);
        Ok(Some((task, action)))
    }

    /// Propose freezing the output after discovering an older writer. Storage
    /// must verify the actual retired delivery and its original absence proof.
    pub fn historical_writer(&self, binding: Binding) -> Result<Option<Self>, TransitionError> {
        self.check_execution(binding.attempt.execution)?;
        self.writers
            .record_historical(binding)?
            .map(|writers| self.with_writers(writers))
            .transpose()
    }
}
