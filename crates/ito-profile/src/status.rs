//! An obstacle describes the current execution only. It is neither stored
//! as user intent nor permission to operate on a writer.

mod discovery;
mod model;
mod peers;
mod reason;
mod recent;
mod sharing;
mod trackers;
#[cfg(test)]
pub(crate) use TaskBlocker::*;
pub use model::{
    Activity, Discovery, DiscoveryIssue, Listening, Mapping, TaskStatus, TaskView, Traffic,
    WaitReason,
};
#[cfg(test)]
pub(crate) use reason::network;
pub(crate) use recent::{Latest, Recent};
pub use sharing::{SharingView, UploadState};
pub use trackers::TrackerStatus;
#[cfg(test)]
pub(crate) fn reported(shared: &crate::Shared, task: &crate::Task) -> Activity {
    reason::status(task, shared.parking.get(task), std::time::Instant::now()).activity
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
    /// Remove this legacy task and add its original torrent with a new application key.
    AddAgain,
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
    /// A backup still needs an independent survey.
    Restore,
    /// Local storage has no free space.
    DiskFull,
    /// A required file is unavailable or held elsewhere.
    Files,
    /// Repeated failures exhausted the automatic recheck attempts.
    Damaged,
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
            ProfileError::UnsupportedNetwork(_) => Self::NetworkConditions,
            ProfileError::UnsupportedLayout => Self::Files,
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
            ProfileError::UnsupportedSharing
            | ProfileError::Storage(_)
            | ProfileError::Service(_)
            | ProfileError::Worker(_)
            | ProfileError::Source(_)
            | ProfileError::Driver(_)
            | ProfileError::ReaderClosed
            | ProfileError::Cancelled
            | ProfileError::Closed
            | ProfileError::Timeout => Self::Backend,
        }
    }

    /// Suggested next step. A blocker never overrides a pause or removal.
    pub fn action(self) -> TaskAction {
        match self {
            Self::Selection => TaskAction::Select,
            Self::NetworkConfirmation | Self::NetworkConditions => TaskAction::ConfigureNetwork,
            Self::MissingMetainfo => TaskAction::AddAgain,
            Self::MetainfoUnconfirmed | Self::Damaged => TaskAction::VerifyFiles,
            Self::Keys => TaskAction::UnlockKeys,
            Self::Restore => TaskAction::VerifyRestore,
            Self::Files => TaskAction::Wait,
            Self::DiskFull => TaskAction::FreeSpace,
            Self::ExitProof | Self::Checkpoint | Self::Worker => TaskAction::VerifyExit,
            Self::Frozen | Self::Backend => TaskAction::Inspect,
        }
    }
}

impl ProfileClient {
    /// Read one authorized revision and the observations for that intent.
    /// Missing and invisible IDs are indistinguishable. Refresh after a
    /// concurrent change. A status never grants file or network access.
    pub fn task_view(&self, task_id: TaskId) -> Result<TaskView, ProfileError> {
        self.shared.call(|| {
            let mut view = read_view(&self.shared.parking, task_id, || {
                ito_runtime::Watch::new(&*self.shared.store)
                    .current(self.scope, task_id)?
                    .ok_or(ProfileError::Missing)
            })?;
            details(
                &self.shared,
                self.scope,
                std::slice::from_mut(&mut view),
                || Ok(()),
            )?;
            current_network(&self.shared, std::slice::from_mut(&mut view));
            self.shared.ensure_open()?;
            Ok(view)
        })
    }
}

// A new policy need not change a task revision or wake its worker yet.
// Check the publication again after the last read on both delivery paths.
pub(crate) fn current_network(shared: &crate::Shared, rows: &mut [TaskView]) {
    let current = shared.network.lock().ok().and_then(|policy| {
        policy
            .as_ref()
            .filter(|_| !shared.closing.load(std::sync::atomic::Ordering::Acquire))
            .map(|snapshot| snapshot.policy().network_version())
    });
    let dht = shared.discovery.status();
    let now = std::time::Instant::now();
    for row in rows {
        let status = &mut row.status;
        recent::expire(status, now);
        if status
            .network
            .is_some_and(|review| Some(review.network_version()) != current)
        {
            status.network = None;
            status.discovery = Discovery::Off;
            status.listening = Listening::Off;
            if matches!(
                status.activity,
                Activity::Transferring
                    | Activity::Sharing
                    | Activity::Blocked(TaskBlocker::NetworkConditions)
            ) {
                status.activity = Activity::Starting;
            }
        } else {
            let permitted = status
                .families
                .and_then(|families| discovery::health(families, dht));
            discovery::current(status, permitted);
        }
        status.authenticating = false;
        status.sampled = None;
        status.pex = false;
        status.families = None;
        row.status.sharing.state = row.upload_state();
    }
}

#[cfg(test)]
pub(crate) fn obstacle(view: TaskView) -> Option<TaskBlocker> {
    if let Activity::Blocked(reason) = view.status.activity {
        return Some(reason);
    }
    None
}

fn read_view(
    parking: &crate::coordinator::Parking,
    task_id: TaskId,
    current: impl FnOnce() -> Result<(crate::Task, crate::Projection), ProfileError>,
) -> Result<TaskView, ProfileError> {
    // A pause seal can replace the old record and retire its live sample
    // during the read. Snapshot the sample first so at least one survives.
    let report = parking.observe(task_id);
    let (task, record) = current()?;
    let status = reason::status(&task, report(&task), std::time::Instant::now());
    Ok(TaskView {
        title: None,
        record,
        status,
    })
}

// Titles are immutable across edits and release. Bound the lookup scratch
// space independently of the full list, and recheck the grant on every page.
pub(crate) fn details(
    shared: &crate::Shared,
    scope: crate::Scope,
    rows: &mut [TaskView],
    check: impl Fn() -> Result<(), ProfileError>,
) -> Result<(), ProfileError> {
    for page in rows.chunks_mut(ito_ports::watch::STATUS_ROWS) {
        check()?;
        let ids: Vec<_> = page
            .iter()
            .map(|row| {
                (
                    row.record.task,
                    row.record.control_version,
                    row.record.revision,
                )
            })
            .collect();
        let details = shared.store.task_details(scope, &ids)?;
        if details.len() != page.len() {
            return Err(StoreFailure::Corrupt.into());
        }
        for (row, detail) in page.iter_mut().zip(details) {
            row.title = detail.title;
            let Some(intent) = detail.intent else {
                continue;
            };
            let sharing = &mut row.status.sharing;
            sharing.intent = intent;
            if let Some(reason) = detail.reached {
                sharing.state = reason.into();
            }
            if detail.has_meter && !row.record.released && sharing.totals.is_none() {
                check()?;
                let _workspace = shared.scheduler.admit_metainfo()?;
                sharing.totals =
                    shared
                        .store
                        .sharing_totals(scope, row.record.task, row.record.revision)?;
            }
        }
    }
    Ok(())
}
