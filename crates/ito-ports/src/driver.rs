//! Trusted session identity, normalized creation evidence and inventory contracts.

use alloc::vec::Vec;

use ito_domain::{
    Binding, CreateAttempt, CreateRejection, Download, NonExecution, OutputId, Session,
};

use crate::service::History;

/// A single source of identity for all capabilities of a driver.
pub trait DriverSession {
    /// The authenticated session this adapter serves.
    fn session(&self) -> Session;
}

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

/// A writer discovered independently of the restored database.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LiveWriter {
    /// Verified internal binding lifetime and original delivery.
    pub binding: Binding,
    /// Output the writer can still modify.
    pub output: OutputId,
    /// Verified for this lifetime during this survey, including paused writers.
    /// If the adapter cannot tell, the survey must be inconclusive.
    pub paused: bool,
}

/// Complete, quiescent inventory including work started after the backup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileInventory {
    /// Storage history in which this survey was requested.
    pub history: History,
    /// Original sessions covered, including retired sessions with no writers.
    pub sessions: Vec<Session>,
    /// Every live writer in the managed profile, including unknown tasks.
    pub writers: Vec<LiveWriter>,
}

/// Independent host authority covering all sessions and managed outputs.
/// The old host must be fenced and previous calls settled before returning
/// Some. A list derived solely from the restored database is insufficient.
pub trait RecoverySurvey {
    /// Return None whenever completeness or exclusive ownership is in doubt.
    fn survey(&self, history: History) -> Option<ProfileInventory>;
}
