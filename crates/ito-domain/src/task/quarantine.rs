use alloc::{sync::Arc, vec::Vec};

use super::{Creation, Desired, NonExecutionProof, Task, TransitionError};
use crate::{Attempt, BindingId, CreateAttempt, RejectionCode};

/// Definitive evidence for one creation attempt, independent of user intent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CreateOutcome {
    /// A writer exists for this binding lifetime.
    Bound(BindingId),
    /// The call was rejected without side effects.
    Rejected(RejectionCode),
    /// A completed investigation ruled out execution.
    NotApplied(NonExecutionProof),
}

impl CreateOutcome {
    // The first accepted result determines retry eligibility. Subsequent
    // evidence agrees on writer identity or absence, not necessarily why.
    fn writer(self) -> Option<BindingId> {
        match self {
            Self::Bound(id) => Some(id),
            Self::Rejected(_) | Self::NotApplied(_) => None,
        }
    }
}

// No allocation outside quarantine. A plan and its snapshot share a sorted,
// immutable set of binding lifetimes, even if more than two writers appear.
pub(super) type QuarantinedWriters = Option<Arc<[BindingId]>>;

/// Obligations that must be committed together while dispatch is frozen.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuarantineAction {
    /// Keep one read-only inventory for this delivery.
    pub attempt: CreateAttempt,
    stops: QuarantinedWriters,
}

impl QuarantineAction {
    /// Ensure a stop for each binding lifetime, without reopening completed stops.
    pub fn stop_targets(&self) -> &[BindingId] {
        self.stops.as_deref().unwrap_or_default()
    }
}

impl Task {
    /// All verified writers for the quarantined delivery, including later discoveries.
    pub fn quarantined_writers(&self) -> &[BindingId] {
        self.quarantined_writers.as_deref().unwrap_or_default()
    }

    pub(super) fn quarantine_action(&self, number: Attempt) -> QuarantineAction {
        QuarantineAction {
            attempt: CreateAttempt {
                execution: self.execution,
                number,
            },
            stops: match self.desired {
                Desired::Run | Desired::Paused => None,
                Desired::Removed => self.quarantined_writers.clone(),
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
        if self.last_attempt() != Some(attempt.number) {
            return Err(TransitionError::UnexpectedAttempt);
        }
        if let Some(id) = observed.writer() {
            self.check_binding_lifetime(id)?;
        }
        Ok(self.merge_outcome(attempt.number, observed)?.map(|task| {
            let action = task.quarantine_action(attempt.number);
            (task, action)
        }))
    }

    fn merge_outcome(
        &self,
        number: Attempt,
        observed: CreateOutcome,
    ) -> Result<Option<Self>, TransitionError> {
        let recorded = match self.creation {
            Creation::Bound(_, id) => CreateOutcome::Bound(id),
            Creation::Rejected(_, code) => CreateOutcome::Rejected(code),
            Creation::Ready | Creation::Superseded => {
                let (_, proof) = self
                    .last_unapplied
                    .ok_or(TransitionError::UnexpectedAttempt)?;
                CreateOutcome::NotApplied(proof)
            }
            Creation::Quarantined { .. } => return self.record_additional_writer(observed),
            Creation::Dispatching(_) | Creation::Uncertain(_) => {
                return Err(TransitionError::UnexpectedAttempt);
            }
        };
        if recorded.writer() == observed.writer() {
            return Ok(None);
        }
        let mut writers: Vec<_> = [recorded.writer(), observed.writer()]
            .into_iter()
            .flatten()
            .collect();
        writers.sort_unstable_by_key(|id| id.get());
        Ok(Some(Self {
            creation: Creation::Quarantined {
                attempt: number,
                recorded,
                observed,
            },
            quarantined_writers: Some(writers.into()),
            last_unapplied: None,
            ..self.next_revision()?
        }))
    }

    fn record_additional_writer(
        &self,
        observed: CreateOutcome,
    ) -> Result<Option<Self>, TransitionError> {
        let Some(id) = observed.writer() else {
            return Ok(None);
        };
        let known = self.quarantined_writers();
        let Err(index) = known.binary_search_by_key(&id.get(), |writer| writer.get()) else {
            return Ok(None);
        };
        let mut next = self.next_revision()?;
        let mut writers = known.to_vec();
        writers.insert(index, id);
        next.quarantined_writers = Some(writers.into());
        Ok(Some(next))
    }
}
