//! Storage outcomes shared by every use case. Adapter diagnostics remain private.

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
    /// A plan is incompatible with its commit entry point, command or proof.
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
