//! A rejection ends the action. Non-execution can permit another attempt.

use super::{Task, TransitionError};
use crate::{BindingId, CreateAttempt, RejectionCode};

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
    pub(super) fn writer(self) -> Option<BindingId> {
        match self {
            Self::Bound(id) => Some(id),
            Self::Rejected(_) | Self::NotApplied(_) => None,
        }
    }
}

impl Task {
    /// Close the action. A rejection never authorizes retry of the same action.
    pub fn reject_create(&self, rejection: CreateRejection) -> Result<Self, TransitionError> {
        self.check_execution(rejection.attempt.execution)?;
        self.with_writers(
            self.writers
                .reject(rejection.attempt.number, rejection.reason)?,
        )
    }

    /// Retire an uncertain delivery. Only a live intent can become ready again.
    /// Neither transition relinquishes ownership of the output.
    pub fn confirm_non_execution(&self, evidence: NonExecution) -> Result<Self, TransitionError> {
        self.check_execution(evidence.attempt.execution)?;
        self.with_writers(
            self.writers
                .not_applied(evidence.attempt.number, evidence.proof)?,
        )
    }
}
