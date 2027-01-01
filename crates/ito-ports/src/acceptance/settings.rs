//! Each setting has one canonical value. A command can advance control
//! once but cannot supply a transfer grant or change file membership.

use crate::sharing::SharingIntent;
use ito_domain::{DomainError, TaskId, TaskLimits};

/// Durable preference for ordinary waiting downloads. The scheduler
/// still protects playback, inherited registrations and existing writers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueMove {
    /// Ahead of all other tasks.
    Front,
    /// Behind all other tasks.
    Back,
    /// Immediately before the named task, under the same principal.
    Before(TaskId),
}

/// Exact arguments of one task configuration command. Receipts keep
/// these operands even after the setting is superseded or removed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskSetting {
    /// Upload policy independent of the current checkpoint.
    Sharing(SharingIntent),
    /// Move one task without disturbing its writer.
    Queue(QueueMove),
    /// Individual transfer ceilings, independent of the profile shares.
    Limits(TaskLimits),
}

impl TaskSetting {
    /// Check intrinsic constraints. The store must still compare the
    /// previous value and check ownership of a relative destination.
    pub fn check(self, task: TaskId) -> Result<(), DomainError> {
        match self {
            Self::Sharing(policy) if !policy.managed() => Err(DomainError::InvalidSharingGoal),
            Self::Queue(QueueMove::Before(anchor)) if anchor == task => {
                Err(DomainError::TaskMismatch)
            }
            Self::Sharing(_) | Self::Queue(_) | Self::Limits(_) => Ok(()),
        }
    }
}
