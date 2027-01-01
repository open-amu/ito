//! Create evidence, including the distinction between an inconclusive
//! observation and an incomplete backend lookup.

mod store;

pub use store::{DeliverySnapshot, DeliveryStore, QueueRank};

use ito_domain::{Binding, CreateAttempt, CreateRejection, Download, NonExecution};

use crate::session::DriverSession;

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

/// No inventory could be completed. Retain the same delivery for a later
/// read-only lookup without registering negative or inconclusive evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InventoryRetry {
    /// The backend or its authoritative ledger is temporarily unavailable.
    Unavailable,
    /// The original call has not settled yet.
    InFlight,
}

/// Trusted adapter for a single immutable session. Calls are made outside
/// storage transactions. A driver must echo the original correlation key.
pub trait CreateDriver: DriverSession {
    /// Issue exactly one authorized create. Return OutcomeUnknown on lost
    /// replies. A rejection guarantees that no writer was started.
    fn create(&self, attempt: CreateAttempt, download: Download) -> CreateEvidence;

    /// Return an error if the lookup cannot run or the call is still in flight.
    /// A completed lookup with no conclusive evidence returns OutcomeUnknown.
    /// NotApplied requires termination and a complete inventory or strong dedup record.
    fn inventory(&self, attempt: CreateAttempt) -> Result<CreateEvidence, InventoryRetry>;
}
