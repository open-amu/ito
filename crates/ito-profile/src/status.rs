//! An obstacle describes the current execution only. It is neither stored
//! as user intent nor permission to operate on a writer.

mod reason;
#[cfg(test)]
pub(crate) use TaskBlocker::*;
#[cfg(test)]
pub(crate) use reason::network;
#[cfg(test)]
pub(crate) fn reported(shared: &crate::Shared, task: &crate::Task) -> Option<TaskBlocker> {
    reason::blocker(task, shared.parking.get(task).0)
}

use crate::{ProfileClient, ProfileError, TaskId};
use ito_domain::{Completion, Desired};
use ito_ports::store::StoreFailure;

/// A safe next step available to the application.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskAction {
    /// Wait for a scheduled retry, another session or a file handle.
    Wait,
    /// Choose the initial files.
    Select,
    /// Confirm settings and current connectivity.
    ConfigureNetwork,
    /// Supply the matching original torrent.
    SupplyMetainfo,
    /// Check the existing data and the supplied identity.
    VerifyFiles,
    /// Unlock the original credential provider.
    UnlockKeys,
    /// Check platform trust support and reopen after repairing it.
    CheckTrust,
    /// Complete an independent inventory of the restored profile.
    VerifyRestore,
    /// Free space and request progress again.
    FreeSpace,
    /// Resolve the original backend independently before restarting.
    VerifyExit,
    /// Inspect the frozen writer and its history.
    Inspect,
}

/// Why a task cannot currently make progress. A missing exit proof can
/// also prevent other sessions from widening their network permissions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskBlocker {
    /// The user has not selected files yet.
    Selection,
    /// The application has not confirmed conditions in this run.
    NetworkConfirmation,
    /// An older task needs verified metainfo.
    MissingMetainfo,
    /// The supplied identity could not verify any selected piece.
    MetainfoUnconfirmed,
    /// A credential provider is unavailable.
    Keys,
    /// Discovery failed on the current route. Wait for the next scheduled
    /// tracker attempt. Existing transfers may still make progress.
    Tracker,
    /// A replacement route has no connections. A prior successful
    /// announcement sets the earliest time to request fresh peers.
    TrackerInterval,
    /// The platform verifier is unavailable for HTTPS discovery.
    TrackerTrust,
    /// A backup still needs an independent survey.
    Restore,
    /// Eight session slots are already reserved.
    Capacity,
    /// A busy resource or stale observation delayed this task alone.
    Retry,
    /// Local storage has no free space.
    DiskFull,
    /// A required file is unavailable or held elsewhere.
    Files,
    /// Current network settings or conditions exclude transfer.
    NetworkConditions,
    /// A missing proof can obstruct network expansion and clean shutdown.
    ExitProof,
    /// An older writer has no usable sealed observation.
    Checkpoint,
    /// Conflicting backend evidence needs independent inspection.
    Frozen,
    /// The backend has stopped responding or failed to initialize.
    Backend,
    /// A session thread exited unexpectedly. Its registration stays reserved.
    Worker,
}

impl TaskBlocker {
    fn after_failure(desired: Desired, error: ProfileError) -> Self {
        match error {
            ProfileError::Missing => Self::MissingMetainfo,
            ProfileError::Storage(StoreFailure::Busy | StoreFailure::StalePlan)
            | ProfileError::Driver(ito_libtorrent::DriverError::Pending) => Self::Retry,
            ProfileError::Storage(StoreFailure::Full | StoreFailure::OutputFull) => Self::DiskFull,
            ProfileError::Storage(StoreFailure::Unauthorized | StoreFailure::Unavailable)
                if desired == Desired::Removed =>
            {
                Self::Files
            }
            ProfileError::Worker(ito_runtime::WorkerError::CheckpointMissing(_)) => {
                Self::Checkpoint
            }
            ProfileError::Thread => Self::Worker,
            ProfileError::Source(ito_ports::sources::SourceError::KeyUnavailable) => Self::Keys,
            ProfileError::Storage(_)
            | ProfileError::Service(_)
            | ProfileError::Worker(_)
            | ProfileError::Source(_)
            | ProfileError::Driver(_)
            | ProfileError::ReaderClosed
            | ProfileError::Closed
            | ProfileError::Timeout => Self::Backend,
        }
    }

    /// Suggested next step. A blocker never overrides a pause or removal.
    pub fn action(self) -> TaskAction {
        match self {
            Self::Selection => TaskAction::Select,
            Self::NetworkConfirmation | Self::NetworkConditions => TaskAction::ConfigureNetwork,
            Self::MissingMetainfo => TaskAction::SupplyMetainfo,
            Self::MetainfoUnconfirmed => TaskAction::VerifyFiles,
            Self::Keys => TaskAction::UnlockKeys,
            Self::TrackerTrust => TaskAction::CheckTrust,
            Self::Restore => TaskAction::VerifyRestore,
            Self::Capacity | Self::Retry | Self::Files | Self::Tracker | Self::TrackerInterval => {
                TaskAction::Wait
            }
            Self::DiskFull => TaskAction::FreeSpace,
            Self::ExitProof | Self::Checkpoint | Self::Worker => TaskAction::VerifyExit,
            Self::Frozen | Self::Backend => TaskAction::Inspect,
        }
    }
}

impl ProfileClient {
    /// Get the last obstacle for this intent. Retry the lookup as the
    /// host progresses. No result implies neither completion nor a grant.
    pub fn blocker(&self, task_id: TaskId) -> Result<Option<TaskBlocker>, ProfileError> {
        let task = self.task(task_id)?;
        let reason = reason::blocker(&task, self.shared.parking.get(&task).0);
        Ok(reason.or_else(|| {
            (task.selection().is_none() && task.desired() == Desired::Run)
                .then_some(TaskBlocker::Selection)
        }))
    }

    /// Return the most recent verified completion observation in this run.
    /// An observation cannot authorize a read. Open a reader separately.
    pub fn completion(&self, task_id: TaskId) -> Result<Option<Completion>, ProfileError> {
        Ok(self.shared.parking.get(&self.task(task_id)?).1)
    }
}
