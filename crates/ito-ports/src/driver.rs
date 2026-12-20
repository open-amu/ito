//! Normalized outcomes of a single create delivery.

use ito_domain::{Binding, CreateAttempt, CreateRejection, NonExecution};

/// Evidence has already passed backend identity and provenance checks.
/// The planner still has to correlate it with the current task.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CreateEvidence {
    /// A timeout or interrupted call. Absence of a reply is not proof of absence.
    OutcomeUnknown(CreateAttempt),
    /// A unique matching binding, observed directly or during reconciliation.
    Bound(Binding),
    /// A definitive, side-effect-free rejection, including its cause.
    Rejected(CreateRejection),
    /// The old call terminated and authoritative evidence rules out execution.
    NotApplied(NonExecution),
}

impl CreateEvidence {
    /// Identity to correlate before interpreting the outcome, including replays.
    pub fn attempt(self) -> CreateAttempt {
        match self {
            Self::OutcomeUnknown(attempt) => attempt,
            Self::Bound(binding) => binding.attempt,
            Self::Rejected(rejection) => rejection.attempt,
            Self::NotApplied(evidence) => evidence.attempt,
        }
    }
}
