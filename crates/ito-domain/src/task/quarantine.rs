use super::{Creation, NonExecutionProof, Task, TransitionError};
use crate::{BindingId, CreateAttempt, RejectionCode};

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

impl Task {
    /// Compare a definitive observation with the recorded result of the same
    /// delivery. Agreement or an existing quarantine leaves the snapshot intact.
    /// A conflict freezes dispatch without changing the user's intent.
    pub fn compare_create_outcome(
        &self,
        attempt: CreateAttempt,
        observed: CreateOutcome,
    ) -> Result<Option<Self>, TransitionError> {
        self.check_execution(attempt.execution)?;
        if self.last_attempt() != Some(attempt.number) {
            return Err(TransitionError::UnexpectedAttempt);
        }
        let recorded = match self.creation {
            Creation::Bound(_, id) => CreateOutcome::Bound(id),
            Creation::Rejected(_, code) => CreateOutcome::Rejected(code),
            Creation::Ready | Creation::Superseded => {
                let (_, proof) = self
                    .last_unapplied
                    .ok_or(TransitionError::UnexpectedAttempt)?;
                CreateOutcome::NotApplied(proof)
            }
            Creation::Quarantined { .. } => return Ok(None),
            Creation::Dispatching(_) | Creation::Uncertain(_) => {
                return Err(TransitionError::UnexpectedAttempt);
            }
        };
        if recorded.writer() == observed.writer() {
            return Ok(None);
        }
        Ok(Some(Self {
            creation: Creation::Quarantined {
                attempt: attempt.number,
                recorded,
                observed,
            },
            last_unapplied: None,
            ..self.next_revision()?
        }))
    }
}
