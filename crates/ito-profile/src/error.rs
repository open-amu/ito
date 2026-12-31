//! Expose stable categories without credential or storage diagnostics.

use ito_libtorrent::DriverError;
use ito_ports::{sources::SourceError, store::StoreFailure};
use ito_runtime::{ServiceError, SourceAdmissionError, WorkerError};
use std::{error::Error, fmt};

/// A failed call may have committed. Resolve an unknown outcome by
/// querying the original receipt or repeating the identical request.
#[derive(Clone, Debug, Eq, PartialEq)]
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
    /// The operation did not finish in time. Retry against fresh state.
    Timeout,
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
        f.write_str(match self {
            Self::Storage(_) => "profile storage unavailable or request refused",
            Self::Service(_) => "request refused",
            Self::Worker(_) => "profile operation incomplete",
            Self::Source(_) => "source unavailable or invalid",
            Self::Driver(_) => "transfer backend unavailable",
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
