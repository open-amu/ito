//! A replacement route can wait for fresh peers without any tracker
//! failure. Preserve definite results across ordinary deferrals.

#[cfg(test)]
mod tests;

use super::{AnnounceProgress, TrackerSlot};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AnnounceResult {
    Keys,
    Trust,
    Failed,
    Waiting,
}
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
    Waiting,
}

impl AnnounceStatus {
    pub(crate) fn result(&self) -> Option<AnnounceResult> {
        let report = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if report.keys_locked {
            return Some(AnnounceResult::Keys);
        }
        let mut failure = None;
        let mut waiting = false;
        for (_, result) in &report.slots {
            match result {
                Response::Sent => return None,
                Response::TrustUnavailable => failure = Some(AnnounceResult::Trust),
                Response::Failed if failure.is_none() => failure = Some(AnnounceResult::Failed),
                Response::Failed => {}
                Response::Waiting => waiting = true,
            }
        }
        failure.or(waiting.then_some(AnnounceResult::Waiting))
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
            Ok(AnnounceProgress::WaitingForInterval(_)) => Response::Waiting,
            Ok(AnnounceProgress::Deferred(_)) => {
                let mut report = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                report
                    .slots
                    .retain(|(key, value)| *key != slot || !matches!(value, Response::Waiting));
                return;
            }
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
            // A stale grant and local contention give no new evidence.
            Err(_) => return,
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
