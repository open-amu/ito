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
    /// Discard the expired view and request a new authorized snapshot.
    CursorExpired,
    /// The host clock predates window issuance. Retry with the original
    /// request after clock recovery, subject to the original deadline.
    ClockRegression,
    /// The key was used with a different window or business command.
    RequestConflict,
    /// A reservation, claim or view exceeds its limit. Release capacity or narrow the filter.
    QuotaExceeded,
    /// A write lost a race. Reload the facts before retrying.
    StalePlan,
    /// A plan is incompatible with its commit entry point, command or proof.
    InvalidPlan,
    /// The evidence identifies no matching create attempt. Keep it separate
    /// from the task and reconcile the original attempt.
    UnmatchedEvidence,
    /// A control target does not match a registered binding. Reload the task
    /// before selecting an action for a verified writer.
    UnmatchedBinding,
    /// The control reply was recorded separately. Inspect the original
    /// action if still pending. Never repeat the call.
    UnmatchedReply,
    /// A post-restore inventory is required before enabling new writers.
    RecoveryRequired,
    /// A whole piece failed verification. Pause a live writer or revoke
    /// inherited completion. Recheck before requesting the piece again.
    /// A paused task needs an explicit resume for repair.
    PieceRecheckRequired {
        /// Zero-based index in the request's manifest.
        piece_index: u32,
    },
    /// The durable format cannot represent an input.
    OutOfRange,
    /// The bounded writer queue or storage is temporarily busy.
    Busy,
    /// The store has begun shutting down.
    Closed,
    /// A transaction was rolled back for lack of storage space.
    Full,
    /// A file write or sync ran out of space or quota. Bytes may have
    /// changed. Stop transfer, free space, sync the original pins and
    /// recheck the data on a fresh writer. Never replay the write.
    OutputFull,
    /// Persisted invariants failed validation.
    Corrupt,
    /// Storage failed before committing the proposed change.
    Unavailable,
    /// Commit or response delivery failed without a conclusive outcome.
    OutcomeUnknown,
}

impl core::fmt::Display for StoreFailure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Unauthorized => "authority missing or revoked",
            Self::WrongEpoch => "store epoch mismatch",
            Self::CursorExpired => "subscription cursor expired",
            Self::RequestExpired => "request window expired",
            Self::ClockRegression => "clock predates request window",
            Self::RequestConflict => "request key conflict",
            Self::QuotaExceeded => "storage quota exceeded",
            Self::StalePlan => "stale commit plan",
            Self::InvalidPlan => "invalid commit plan",
            Self::UnmatchedEvidence => "unmatched create evidence",
            Self::UnmatchedBinding => "unmatched control binding",
            Self::UnmatchedReply => "unmatched control reply",
            Self::RecoveryRequired => "restored profile requires inventory",
            Self::PieceRecheckRequired { piece_index } => {
                return write!(f, "piece {piece_index} needs a paused recheck");
            }
            Self::OutOfRange => "value outside storage range",
            Self::Busy => "storage busy",
            Self::Closed => "storage closed",
            Self::Full => "storage full",
            Self::OutputFull => "output full with uncertain data",
            Self::Corrupt => "inconsistent stored facts",
            Self::Unavailable => "storage unavailable",
            Self::OutcomeUnknown => "commit outcome unknown",
        })
    }
}

impl core::error::Error for StoreFailure {}
