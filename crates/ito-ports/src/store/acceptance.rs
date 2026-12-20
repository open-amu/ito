use super::{Claim, CommitPlan};
use crate::service::{Receipt, Request, Scope};
use ito_domain::{ExecutionId, OutputId, RequestId, Task, TaskId};

/// One admission snapshot. A create may reserve identities durably. This
/// grants no claim, dispatch permission, or receipt before acceptance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Admission {
    /// Already accepted with the same immutable parameters.
    Replay(Receipt),
    /// The output was already claimed. No new identities were reserved.
    Occupied(OutputId),
    /// Reserved identities and current ownership of the requested output.
    Create {
        /// Unused task identity to recheck at commit.
        task: TaskId,
        /// Unused execution identity.
        execution: ExecutionId,
        /// Output ownership observed alongside the reserved identities.
        claim: Claim,
    },
    /// Current visible target for pause or resume.
    Control(Option<Task>),
    /// Current visible removal target, if any.
    Remove(Option<Task>),
}

/// Durable acceptance boundary. The adapter serializes writes. Readers see
/// only committed facts and do not hold a transaction across planning.
pub trait AcceptanceStore {
    /// Resolve a replay before checking a new request's preconditions.
    fn prepare(&self, request: Request) -> Result<Admission, StoreFailure>;

    /// Recheck scope, replay, window, snapshot and claim in the write transaction.
    /// The supplied plan must describe exactly this request.
    fn commit(&self, request: Request, plan: CommitPlan) -> Result<Receipt, StoreFailure>;

    /// Read the original receipt under current authorization.
    fn receipt(&self, scope: Scope, request: RequestId) -> Result<Option<Receipt>, StoreFailure>;

    /// Read the current projection, hiding tasks owned by other principals.
    fn task(&self, scope: Scope, task: TaskId) -> Result<Option<Task>, StoreFailure>;
}

/// Stable failures. Only an unknown outcome requires resolving whether a commit took effect.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoreFailure {
    /// Invalid or revoked authority.
    Unauthorized,
    /// The targeted or original history differs from the active one.
    WrongEpoch,
    /// No receipt exists and the window is no longer valid.
    RequestExpired,
    /// The host clock predates window issuance. Retry with the original
    /// request after clock recovery, subject to the original deadline.
    ClockRegression,
    /// The key was used with a different window or business command.
    RequestConflict,
    /// A new identity reservation or output claim would exceed the principal's limit.
    QuotaExceeded,
    /// A write lost a race. Reload the facts before retrying.
    StalePlan,
    /// A plan did not represent the supplied command.
    InvalidPlan,
    /// The observation identifies no matching delivery or binding lifetime.
    UnmatchedEvidence,
    /// A post-restore inventory is required before enabling new writers.
    RecoveryRequired,
    /// The durable format cannot represent an input.
    OutOfRange,
    /// The bounded writer queue or storage is temporarily busy.
    Busy,
    /// The store has begun shutting down.
    Closed,
    /// A transaction was rolled back for lack of storage space.
    Full,
    /// Persisted invariants failed validation.
    Corrupt,
    /// Storage failed before committing the proposed change.
    Unavailable,
    /// Commit or response delivery failed without a conclusive outcome.
    OutcomeUnknown,
}

impl core::fmt::Display for StoreFailure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "storage failure ({self:?})")
    }
}

impl core::error::Error for StoreFailure {}
