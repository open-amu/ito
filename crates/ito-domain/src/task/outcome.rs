use super::{Creation, Desired, Task, TransitionError};
use crate::{CreateAttempt, RejectionCode};

/// The driver definitively rejected a delivery without starting a writer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CreateRejection {
    /// Delivery to which the refusal applies.
    pub attempt: CreateAttempt,
    /// A stable reason, never a raw driver message.
    pub reason: RejectionCode,
}

/// Evidence that an interrupted delivery never took effect. Both cases require
/// the original call to have terminated. An isolated negative lookup is insufficient.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NonExecutionProof {
    /// Complete, authoritative inventory covering the entire lifetime of the call.
    CompleteInventory,
    /// A strong idempotency record explicitly establishing non-execution.
    IdempotencyRecord,
}

/// A verified negative result for one specific uncertain delivery.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NonExecution {
    /// Delivery whose outcome was previously unknown.
    pub attempt: CreateAttempt,
    /// Basis verified by the driver adapter.
    pub proof: NonExecutionProof,
}

impl Task {
    /// Close the action. A rejection never authorizes retry of the same action.
    pub fn reject_create(&self, rejection: CreateRejection) -> Result<Self, TransitionError> {
        self.check_pending(rejection.attempt)?;
        Ok(Self {
            creation: Creation::Rejected(rejection.attempt.number, rejection.reason),
            ..self.next_revision()?
        })
    }

    /// Retire an uncertain delivery. Only a live intent can become ready again.
    /// Neither transition relinquishes ownership of the output.
    pub fn confirm_non_execution(&self, evidence: NonExecution) -> Result<Self, TransitionError> {
        let attempt = evidence.attempt;
        self.check_execution(attempt.execution)?;
        if self.creation != Creation::Uncertain(attempt.number) {
            return Err(TransitionError::UnexpectedAttempt);
        }
        let creation = match self.desired {
            Desired::Run | Desired::Paused => Creation::Ready,
            Desired::Removed => Creation::Superseded,
        };
        Ok(Self {
            creation,
            last_unapplied: Some((attempt.number, evidence.proof)),
            ..self.next_revision()?
        })
    }
}
