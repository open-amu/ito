//! Rejected transitions leave the original task and its version tokens intact.

use core::fmt;

use crate::ControlVersion;

/// A rejected change never modifies the input snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransitionError {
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
    /// A new revision or control version cannot be represented.
    VersionExhausted,
}

impl fmt::Display for TransitionError {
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
            Self::VersionExhausted => f.write_str("task version exhausted"),
        }
    }
}

impl core::error::Error for TransitionError {}
