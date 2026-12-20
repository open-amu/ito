use core::fmt;
use ito_domain::TransitionError;

/// Planning failures have no side effects. Conflicting evidence requires
/// investigation of the existing writer, never an automatic second create.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlanError {
    /// The proposed task key already has a history, including a tombstone.
    TaskAlreadyExists,
    /// No task exists for the requested change.
    TaskNotFound,
    /// The requested managed output is reserved.
    OutputOccupied,
    /// No evidence of the required ownership was available.
    OwnershipUnverified,
    /// Two different bindings were attributed to a single delivery.
    ConflictingBinding,
    /// A definitive outcome contradicts an already recorded result.
    ConflictingOutcome,
    /// The proposed change violates a domain rule.
    Transition(TransitionError),
}

impl From<TransitionError> for PlanError {
    fn from(error: TransitionError) -> Self {
        Self::Transition(error)
    }
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TaskAlreadyExists => f.write_str("task ID already in use"),
            Self::TaskNotFound => f.write_str("task not found"),
            Self::OutputOccupied => f.write_str("output already reserved"),
            Self::OwnershipUnverified => f.write_str("required ownership could not be verified"),
            Self::ConflictingBinding => f.write_str("conflicting bindings for one delivery"),
            Self::ConflictingOutcome => f.write_str("incompatible outcomes for one delivery"),
            Self::Transition(error) => write!(f, "invalid transition: {error}"),
        }
    }
}

impl core::error::Error for PlanError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Transition(error) => Some(error),
            _ => None,
        }
    }
}
