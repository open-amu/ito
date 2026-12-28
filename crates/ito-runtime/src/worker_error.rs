//! A blocked or uncorrelated delivery is distinct from a backend rejection.

use std::{error::Error, fmt};

use ito_domain::{Binding, SelectionKey, Session, TaskId};
use ito_engine::PlanError;
use ito_ports::{control::Action, store::StoreFailure};

/// Stable outcomes for host scheduling and diagnostics.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkerError {
    /// A bounded discovery failure. Contains no endpoint or backend diagnostic.
    Tracker(ito_ports::network::TrackerError),
    /// The original backend session is unavailable. Never reroute automatically.
    DriverNotBuilt(Session),
    /// No checkpoint matches this history and selection. Keep ownership,
    /// obtain a fresh flush from the original writer or stop automatic restart.
    CheckpointMissing(TaskId),
    /// A legacy task failed every selected piece after a one-time supply.
    /// Keep the writer paused and ask the user to verify or remove the task.
    MetainfoUnconfirmed(TaskId),
    /// The replacement writer has no sealed observation yet. Pump
    /// [crate::Checkpoints::recheck] before requesting another capture.
    CheckpointRecheckRequired(Binding),
    /// The live driver contradicted its session's declared picker format.
    /// Retain the claim and verify the session before retrying. A different
    /// historical bitmap alone only requires a full selected-piece scan.
    IncompatibleCheckpoint(Session),
    /// The storage history was restored and has not been independently surveyed.
    RecoveryRequired,
    /// Create evidence could not be attributed to the indicated attempt.
    /// Reconcile that attempt before considering another create.
    UnmatchedEvidence,
    /// A control reply could not be attributed to the indicated action.
    /// Inspect the original action if pending. Do not resend it.
    UnmatchedReply,
    /// One stop reply exceeds its byte reservation. Keep the claim and
    /// request a bounded reply for the original action. Do not resend the
    /// stop, drop children or assume that an idle queue will help.
    StopReportTooLarge {
        /// Original action for a call or lookup. For an unsolicited reply
        /// this is the reported key, not proof of a matching delivery.
        action: Box<Action>,
        /// Child lifetimes supplied in this reply.
        actual: usize,
        /// Child lifetimes permitted in one reply for this profile.
        limit: usize,
    },
    /// The entire priority readback must fit. Correct the driver or budget
    /// and inspect the original action. Do not truncate it or send it again.
    SelectionReportTooLarge {
        /// Original action, or the reported key for unsolicited replies.
        action: Box<Action>,
        /// Number of reported priority slots, including padding.
        actual: usize,
        /// Maximum number of slots accepted for this reply.
        limit: usize,
    },
    /// The physical group could not be pinned. Coalesce diagnostics by
    /// binding and selection, back off and reload before retrying. This
    /// worker acquired no grant. Do not block pause or removal on retry.
    PayloadPinUnavailable {
        /// Original writer lifetime.
        binding: Binding,
        /// Exact choice this worker tried to pin.
        selection: SelectionKey,
    },
    /// The task is not eligible for the requested transition.
    Planning(PlanError),
    /// The store did not confirm the requested operation.
    Storage(StoreFailure),
    /// The issued control could not be returned to read-only inspection.
    RetryInspection {
        /// Supply this action to [`crate::Controls::retry_inspection`].
        action: Action,
        /// Last storage failure while retaining the inspection obligation.
        cause: StoreFailure,
    },
}

impl From<ito_ports::network::TrackerError> for WorkerError {
    fn from(value: ito_ports::network::TrackerError) -> Self {
        Self::Tracker(value)
    }
}

impl From<StoreFailure> for WorkerError {
    fn from(value: StoreFailure) -> Self {
        match value {
            StoreFailure::UnmatchedEvidence => Self::UnmatchedEvidence,
            StoreFailure::UnmatchedReply => Self::UnmatchedReply,
            StoreFailure::RecoveryRequired => Self::RecoveryRequired,
            other => Self::Storage(other),
        }
    }
}

impl From<PlanError> for WorkerError {
    fn from(value: PlanError) -> Self {
        Self::Planning(value)
    }
}

impl fmt::Display for WorkerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tracker(error) => write!(f, "tracker operation failed ({error:?})"),
            Self::DriverNotBuilt(_) => f.write_str("original driver session unavailable"),
            Self::MetainfoUnconfirmed(_) => f.write_str("supplied metainfo requires confirmation"),
            Self::CheckpointMissing(_) => {
                f.write_str("no checkpoint for the current selection and history")
            }
            Self::CheckpointRecheckRequired(_) => f.write_str("checkpoint requires recheck"),
            Self::IncompatibleCheckpoint(_) => f.write_str("checkpoint format mismatch"),
            Self::RecoveryRequired => f.write_str("restored profile requires inventory"),
            Self::UnmatchedEvidence => f.write_str("unmatched create evidence"),
            Self::UnmatchedReply => f.write_str("unmatched control reply"),
            Self::StopReportTooLarge { actual, limit, .. } => {
                write!(f, "stop report has {actual} children, limit is {limit}")
            }
            Self::SelectionReportTooLarge { actual, limit, .. } => {
                write!(f, "selection report has {actual} slots, limit is {limit}")
            }
            Self::PayloadPinUnavailable { .. } => {
                f.write_str("payload pin unavailable, back off before retrying")
            }
            Self::Planning(e) => e.fmt(f),
            Self::Storage(e) => e.fmt(f),
            Self::RetryInspection { cause, .. } => {
                write!(f, "control inspection needs retry ({cause})")
            }
        }
    }
}

impl Error for WorkerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::PayloadPinUnavailable { .. } => Some(&StoreFailure::Unavailable),
            Self::Planning(error) => Some(error),
            Self::Storage(error) | Self::RetryInspection { cause: error, .. } => Some(error),
            Self::Tracker(_)
            | Self::DriverNotBuilt(_)
            | Self::MetainfoUnconfirmed(_)
            | Self::CheckpointMissing(_)
            | Self::CheckpointRecheckRequired(_)
            | Self::IncompatibleCheckpoint(_)
            | Self::RecoveryRequired
            | Self::UnmatchedEvidence
            | Self::StopReportTooLarge { .. }
            | Self::SelectionReportTooLarge { .. }
            | Self::UnmatchedReply => None,
        }
    }
}
