//! Resolve caller inputs into one exact edit before issuing a request.

mod submit;
#[cfg(test)]
mod tests;

use super::ProfileClient;
use crate::{ControlVersion, FileId, ProfileError, SharingPolicy, StoreFailure, Task};
use ito_credentials::TrackerEdit;
use ito_domain::TaskLimits;
use ito_ports::{
    acceptance::{QueueMove, TaskSetting},
    files::{FilePreference, MAX_TARGETS},
    network::TrackerSlot,
};
use std::fmt;

/// One change to a task's stored settings. Tracker addresses may contain
/// credentials. Supply them only to the edit and never include them in logs.
#[derive(Clone, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum TaskEdit {
    /// Reorder ordinary waiting tasks. Existing writers keep their places.
    Queue(QueueMove),
    /// Replace all three optional task limits. None inherits the profile share.
    Limits(TaskLimits),
    /// Replace the complete set of preferred IDs within the current choice.
    /// An empty set gives every selected file ordinary priority.
    Prefer(Vec<FileId>),
    /// Change the upload goal. This never grants a transfer by itself.
    Sharing(SharingPolicy),
    /// Append a public tracker. An exact duplicate keeps its existing position.
    AddTracker {
        /// Full address for the encrypted batch.
        url: String,
    },
    /// Replace a public tracker at the observed control version.
    ReplaceTracker {
        /// Initial source slot reported by the authorized tracker list.
        slot: TrackerSlot,
        /// New address in the same tier.
        url: String,
    },
    /// Remove a public tracker at the observed control version.
    RemoveTracker {
        /// Initial source slot reported by the authorized tracker list.
        slot: TrackerSlot,
    },
}

impl fmt::Debug for TaskEdit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Queue(_) => "Queue(..)",
            Self::Limits(_) => "Limits(..)",
            Self::Sharing(_) => "Sharing(..)",
            Self::Prefer(_) => "Prefer(..)",
            Self::AddTracker { .. } => "AddTracker { .. }",
            Self::ReplaceTracker { .. } => "ReplaceTracker { .. }",
            Self::RemoveTracker { .. } => "RemoveTracker { .. }",
        })
    }
}

impl TaskEdit {
    pub(super) fn tracker(
        &self,
        expected: Option<ControlVersion>,
    ) -> Result<Option<TrackerEdit<'_>>, ProfileError> {
        // Ordinals can move after an edit. Without an explicit version
        // even a repeated removal could consume the following tracker.
        let ordinal = |slot| match (slot, expected) {
            (TrackerSlot::Initial(index), Some(_)) => Ok(index),
            _ => Err(StoreFailure::InvalidPlan),
        };
        Ok(match self {
            Self::AddTracker { url } => Some(TrackerEdit::Add(url)),
            Self::ReplaceTracker { slot, url } => Some(TrackerEdit::Replace {
                ordinal: ordinal(*slot)?,
                url,
            }),
            Self::RemoveTracker { slot } => Some(TrackerEdit::Remove(ordinal(*slot)?)),
            Self::Queue(_) | Self::Limits(_) | Self::Sharing(_) | Self::Prefer(_) => None,
        })
    }
}

impl ProfileClient {
    pub(super) fn preferred(
        &self,
        current: &Task,
        files: &[FileId],
    ) -> Result<TaskSetting, ProfileError> {
        if files.len() > MAX_TARGETS {
            return Err(StoreFailure::OutOfRange.into());
        }
        let (actual, selected) = self
            .shared
            .store
            .requested_files(self.scope, current.execution().task)?
            .ok_or(ProfileError::Missing)?;
        if current.execution() != actual.execution()
            || current.control_version() != actual.control_version()
            || current.selection() != actual.selection()
        {
            return Err(StoreFailure::Busy.into());
        }
        Ok(TaskSetting::Files {
            execution: current.execution().id,
            selection: current.selection().ok_or(StoreFailure::InvalidPlan)?.key(),
            first: FilePreference::new(&selected, files)?,
        })
    }
}
