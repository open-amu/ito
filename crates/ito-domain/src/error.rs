//! Domain errors distinguish invalid inputs, stale observations and exhausted counters.

use core::fmt;

use crate::ControlVersion;

/// A domain rule rejected input, evidence or a proposed transition.
/// Failure never modifies the input snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DomainError {
    /// The command targets a different task.
    TaskMismatch,
    /// Another user command has advanced the control version.
    VersionConflict {
        /// Version supplied by the caller.
        expected: ControlVersion,
        /// Version observed on the task.
        actual: ControlVersion,
    },
    /// The execution or backend session has changed.
    StaleExecution,
    /// This intent was already terminated.
    AlreadyRemoved,
    /// A different request already selected this intent.
    UnchangedIntent,
    /// The stored commands cannot lead to this intent. Reject the snapshot and investigate.
    InvalidIntentHistory,
    /// The create action is no longer eligible for delivery.
    NotReady,
    /// A delivery number was reused or evidence names the wrong attempt.
    UnexpectedAttempt,
    /// Reject malformed or ambiguous content layouts before assigning any files.
    InvalidManifest,
    /// Reload the immutable manifest and obtain a new selection.
    ManifestChanged,
    /// Supply a nonempty set of distinct payload identities.
    InvalidSelection,
    /// Read the latest selection before proposing another change.
    SelectionConflict,
    /// Keep the payload barrier closed and inspect the effective priorities.
    UnconfirmedSelection,
    /// Correct the byte request before retrying.
    InvalidRange,
    /// Reduce the requested range or reject the unrepresentable layout.
    RangeOverflow,
    /// Correct the thresholds before retrying.
    InvalidSharingGoal,
    /// Discard conflicting readings and obtain a fresh sample.
    StaleSample,
    /// Stop accounting and report exhausted capacity. Never wrap a total.
    CounterOverflow,
    /// Reject inconsistent continuity evidence and inspect the binding.
    InvalidSharingHistory,
    /// A new revision, control or selection version cannot be represented.
    VersionExhausted,
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TaskMismatch => f.write_str("command and snapshot refer to different tasks"),
            Self::VersionConflict { expected, actual } => write!(
                f,
                "expected control version {}, found {}",
                expected.get(),
                actual.get()
            ),
            Self::StaleExecution => f.write_str("execution or backend session does not match"),
            Self::AlreadyRemoved => f.write_str("task already removed"),
            Self::UnchangedIntent => f.write_str("task already has the requested intent"),
            Self::InvalidIntentHistory => f.write_str("inconsistent intent history"),
            Self::NotReady => f.write_str("create is ineligible for delivery"),
            Self::UnexpectedAttempt => f.write_str("unexpected create attempt"),
            Self::InvalidManifest => f.write_str("invalid content manifest"),
            Self::ManifestChanged => f.write_str("content manifest changed"),
            Self::InvalidSelection => f.write_str("invalid file selection"),
            Self::SelectionConflict => f.write_str("selection version conflict"),
            Self::UnconfirmedSelection => f.write_str("selection not confirmed"),
            Self::InvalidRange => f.write_str("invalid byte range"),
            Self::RangeOverflow => f.write_str("range overflow"),
            Self::InvalidSharingGoal => f.write_str("invalid sharing goal"),
            Self::StaleSample => f.write_str("stale sharing sample"),
            Self::CounterOverflow => f.write_str("sharing counter overflow"),
            Self::InvalidSharingHistory => f.write_str("invalid sharing history"),
            Self::VersionExhausted => f.write_str("version exhausted"),
        }
    }
}

impl core::error::Error for DomainError {}
