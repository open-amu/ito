//! Expose stable categories without credential or storage diagnostics.

mod action;
#[cfg(test)]
mod tests;

use ito_domain::NetworkCapabilities;
use ito_libtorrent::DriverError;
use ito_ports::{sources::SourceError, store::StoreFailure};
use ito_runtime::{ServiceError, SourceAdmissionError, WorkerError};
use std::{error::Error, fmt};

/// A failed call may have committed. Consult [Self::action] before deciding
/// whether the original operation can be repeated.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Error))]
pub enum ProfileError {
    /// Check the history and claim. Retry Busy with the original request.
    Storage(StoreFailure),
    /// Reload the version before proposing a different intent.
    Service(ServiceError),
    /// Reinspect task state before retrying a host operation.
    Worker(WorkerError),
    /// Unlock the key provider or correct the input. Never drop the source list.
    Source(SourceError),
    /// The transfer session could not complete a local operation.
    Driver(DriverError),
    /// The requested features are unsupported. Omit the listed capabilities
    /// or leave the current network settings unchanged.
    UnsupportedNetwork(NetworkCapabilities),
    /// Completed seeding is unavailable. Choose Disabled or DuringDownload.
    UnsupportedSharing,
    /// The save directory uses the old private layout. Leave it untouched
    /// and add the downloads to a fresh profile.
    UnsupportedLayout,
    /// No live task visible under this grant. Refresh the authorized view.
    Missing,
    /// The playback lease or worker ended. Refresh the task and open a
    /// new reader if playback is still wanted. The profile can remain open.
    ReaderClosed,
    /// The application cancelled this subscription or reader. Open a new
    /// one to continue. Other handles remain usable.
    Cancelled,
    /// Profile admission ended. Finish closing the profile before reopening.
    Closed,
    /// A worker failed or could not start. Close and recover the profile.
    Thread,
    /// The wait expired. Check the current state before deciding what to
    /// do next. A timeout alone proves nothing about the result.
    Timeout,
}

/// Suggested next step after a call fails. This does not authorize any
/// operation. Task blockers have their own [crate::TaskAction].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum ErrorAction {
    /// Wait before retrying the refused call with unchanged input.
    /// Inspect a create, restore or backup destination before another attempt.
    RetryLater,
    /// Let the pending work progress and check its status again.
    Wait,
    /// Check the original result before any new action. An identical add
    /// can recover its receipt. Reopen after uncertain key publication.
    /// Never resend a driver call or infer failure from a lost reply.
    ResolveOutcome,
    /// Read the latest authorized view, including control version and selection.
    Refresh,
    /// Verify the grant, storage permissions and ownership of the original root.
    CheckAccess,
    /// Check the active profile history and obtain a grant for that history.
    CheckHistory,
    /// Check the original application ID and input. Never assign a fresh ID to a retry.
    CheckTaskId,
    /// Wait for the system clock to recover before trying the original request again.
    CheckClock,
    /// Correct the invalid input before submitting it again.
    CorrectInput,
    /// Reduce the request or choose content within the supported limits.
    CheckLimits,
    /// Release occupied capacity or narrow the subscription filter.
    FreeCapacity,
    /// A transaction rolled back. Free storage space before another attempt.
    FreeSpace,
    /// Output may have changed. Free space, retain the original writer and
    /// request progress again. Let the profile drain and recheck the files.
    FreeSpaceAndRecheck,
    /// Check the original storage, file identities and accessibility.
    VerifyFiles,
    /// Wait for verification and resume a paused task if repair is wanted.
    Recheck,
    /// Restore access to the original provider and key material.
    UnlockKeys,
    /// Repair platform trust and reopen before using HTTPS.
    CheckTrust,
    /// Review the requested features and current network conditions.
    ConfigureNetwork,
    /// Supply an independent inventory of the restored profile.
    VerifyRestore,
    /// Locate the original backend or establish that it exited.
    VerifyExit,
    /// Check task state and replace only the ended reader or subscription.
    ReopenHandle,
    /// Finish shutting down the old profile before opening another one.
    ReopenProfile,
    /// Leave the old layout untouched and use a fresh profile and directory.
    NewProfile,
    /// Respect cancellation. Open a new handle only on fresh demand.
    Stop,
    /// Preserve evidence and request human inspection before proceeding.
    Inspect,
}

impl From<ServiceError> for ProfileError {
    fn from(value: ServiceError) -> Self {
        match value {
            ServiceError::Storage(error) => error.into(),
            ServiceError::Planning(_) => Self::Service(value),
        }
    }
}

impl From<WorkerError> for ProfileError {
    fn from(value: WorkerError) -> Self {
        match value {
            WorkerError::Storage(error) => error.into(),
            other => Self::Worker(other),
        }
    }
}

impl From<SourceAdmissionError> for ProfileError {
    fn from(value: SourceAdmissionError) -> Self {
        match value {
            SourceAdmissionError::Service(error) => error.into(),
            SourceAdmissionError::Sources(error) => error.into(),
        }
    }
}

impl From<DriverError> for ProfileError {
    fn from(value: DriverError) -> Self {
        match value {
            DriverError::Storage(error) => error.into(),
            other => Self::Driver(other),
        }
    }
}

impl From<SourceError> for ProfileError {
    fn from(value: SourceError) -> Self {
        Self::Source(value)
    }
}

impl From<StoreFailure> for ProfileError {
    fn from(value: StoreFailure) -> Self {
        Self::Storage(value)
    }
}

impl From<ito_sqlite::StoreError> for ProfileError {
    fn from(value: ito_sqlite::StoreError) -> Self {
        Self::Storage(value.into())
    }
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A generic refusal would imply rollback after an uncertain write.
        let next = self.action();
        if next == ErrorAction::ResolveOutcome {
            return f.write_str("operation outcome needs verification");
        }
        if next == ErrorAction::FreeSpaceAndRecheck {
            return f.write_str("output full with uncertain data");
        }
        f.write_str(match self {
            Self::Storage(_) => "profile storage unavailable or request refused",
            Self::Service(_) => "request refused",
            Self::Worker(_) => "profile operation incomplete",
            Self::Source(_) => "source unavailable or invalid",
            Self::Driver(_) => "transfer backend unavailable",
            Self::UnsupportedNetwork(_) => "unsupported network capabilities",
            Self::UnsupportedSharing => "unsupported sharing policy",
            Self::UnsupportedLayout => "unsupported download layout",
            Self::Missing => "task or metainfo unavailable",
            Self::ReaderClosed => "playback reader closed",
            Self::Cancelled => "operation cancelled",
            Self::Closed => "profile closed",
            Self::Thread => "profile worker unavailable",
            Self::Timeout => "operation timed out",
        })
    }
}
impl Error for ProfileError {}
