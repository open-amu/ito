//! Keep only the last definite result per slot on this route. Key
//! availability and a successful announcement require separate evidence.

#[cfg(test)]
mod tests;

use super::{AnnounceProgress, TrackerSlot};
use crate::TaskBlocker;
use ito_ports::network::TrackerError;
use ito_runtime::WorkerError;
use std::sync::{Mutex, PoisonError};

#[derive(Default)]
pub(crate) struct AnnounceStatus(Mutex<Report>);

#[derive(Default)]
struct Report {
    keys_locked: bool,
    // At most MAX_SOURCES distinct ordinals per authenticated batch.
    slots: Vec<(TrackerSlot, Response)>,
}

enum Response {
    Sent,
    Failed,
    TrustUnavailable,
}

impl AnnounceStatus {
    pub(crate) fn blocker(&self) -> Option<TaskBlocker> {
        let report = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if report.keys_locked {
            return Some(TaskBlocker::Keys);
        }
        let mut blocker = None;
        for (_, result) in &report.slots {
            match result {
                Response::Sent => return None,
                Response::TrustUnavailable => blocker = Some(TaskBlocker::TrackerTrust),
                Response::Failed if blocker.is_none() => blocker = Some(TaskBlocker::Tracker),
                Response::Failed => {}
            }
        }
        blocker
    }

    pub(super) fn authenticated(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys_locked = false;
    }

    pub(super) fn locked(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys_locked = true;
    }

    pub(super) fn record(&self, slot: TrackerSlot, result: &Result<AnnounceProgress, WorkerError>) {
        let response = match result {
            Ok(AnnounceProgress::Sent { .. }) => Response::Sent,
            Err(WorkerError::Tracker(cause)) => match cause {
                TrackerError::KeyUnavailable => return self.locked(),
                TrackerError::TrustUnavailable => Response::TrustUnavailable,
                TrackerError::Busy | TrackerError::Cancelled | TrackerError::Forbidden => return,
                TrackerError::Invalid
                | TrackerError::RouteUnavailable
                | TrackerError::Unavailable
                | TrackerError::ConnectTimeout
                | TrackerError::Timeout
                | TrackerError::Limit
                | TrackerError::Rejected
                | TrackerError::Malformed => Response::Failed,
            },
            // Deferral, a stale grant and local contention give no new evidence.
            Ok(AnnounceProgress::Deferred(_)) | Err(_) => return,
        };
        let mut report = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if report.keys_locked {
            return;
        }
        if let Some((_, last)) = report.slots.iter_mut().find(|(key, _)| *key == slot) {
            *last = response;
        } else {
            report.slots.push((slot, response));
        }
    }
}
