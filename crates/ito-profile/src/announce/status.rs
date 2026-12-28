//! The session reads a single sanitized observation for the current route.
//! Key availability and a successful announcement require separate evidence.

#[cfg(test)]
mod tests;

use super::{AnnounceProgress, ProfileError};
use crate::TaskBlocker;
use ito_ports::{network::TrackerError, sources::SourceError};
use ito_runtime::WorkerError;
use std::sync::{Mutex, PoisonError};

#[derive(Default)]
pub(crate) struct AnnounceStatus(Mutex<Report>);

#[derive(Default)]
enum Report {
    #[default]
    Clear,
    Retry,
    Keys {
        previous_retry: bool,
    },
}

impl AnnounceStatus {
    pub(crate) fn blocker(&self) -> Option<TaskBlocker> {
        match *self.0.lock().unwrap_or_else(PoisonError::into_inner) {
            Report::Clear => None,
            Report::Retry => Some(TaskBlocker::Tracker),
            Report::Keys { .. } => Some(TaskBlocker::Keys),
        }
    }

    pub(super) fn authenticated(&self) {
        let mut report = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Report::Keys { previous_retry } = *report {
            *report = if previous_retry {
                Report::Retry
            } else {
                Report::Clear
            };
        }
    }

    pub(super) fn record(&self, result: Result<Option<AnnounceProgress>, ProfileError>) {
        let mut report = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match result {
            Ok(None | Some(AnnounceProgress::Deferred(_)))
            | Err(
                ProfileError::Worker(WorkerError::Tracker(TrackerError::Cancelled))
                | ProfileError::Closed,
            ) => {}
            Ok(Some(AnnounceProgress::Sent { .. })) => *report = Report::Clear,
            Err(error) => {
                if matches!(*report, Report::Keys { .. }) {
                    return;
                }
                *report = if matches!(
                    error,
                    ProfileError::Source(SourceError::KeyUnavailable)
                        | ProfileError::Worker(WorkerError::Tracker(TrackerError::KeyUnavailable))
                ) {
                    Report::Keys {
                        previous_retry: matches!(*report, Report::Retry),
                    }
                } else {
                    Report::Retry
                };
            }
        }
    }
}
