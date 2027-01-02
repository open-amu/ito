//! A replacement route can wait for fresh peers without any tracker
//! failure. Preserve definite results across ordinary deferrals.

#[cfg(test)]
mod tests;

use super::{AnnounceProgress, TrackerSlot};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AnnounceResult {
    Authenticating,
    Keys,
    Trust,
    Failed,
    Waiting(Instant),
}
use ito_domain::{NetworkCapabilities, NetworkCapability};
use ito_ports::network::{TrackerError, TrackerProtocol};
use ito_ports::sources::TrackerBatch;
use ito_runtime::WorkerError;
use std::{
    sync::{Mutex, PoisonError},
    time::Instant,
};

#[derive(Default)]
pub(crate) struct AnnounceStatus(Mutex<Report>);

#[derive(Default)]
struct Report {
    keys_locked: bool,
    source: Option<NetworkCapabilities>,
    initial: Option<TrackerBatch>,
    // At most MAX_SOURCES distinct ordinals per authenticated batch.
    slots: Vec<(TrackerSlot, Response)>,
}

enum Response {
    Sent,
    Failed,
    TrustUnavailable,
    Waiting(Instant),
}

impl Report {
    fn result(&self) -> Option<AnnounceResult> {
        if self.keys_locked {
            return Some(AnnounceResult::Keys);
        }
        let mut failure = None;
        let mut waiting: Option<Instant> = None;
        for (_, result) in &self.slots {
            match result {
                Response::Sent => return None,
                Response::TrustUnavailable => failure = Some(AnnounceResult::Trust),
                Response::Failed if failure.is_none() => failure = Some(AnnounceResult::Failed),
                Response::Failed => {}
                Response::Waiting(until) => {
                    waiting = Some(waiting.map_or(*until, |prior| prior.min(*until)))
                }
            }
        }
        failure.or(waiting.map(AnnounceResult::Waiting))
    }
}

impl AnnounceStatus {
    // Read both facts under one lock. No decrypted endpoint or peer
    // address travels with a policy observation.
    pub(crate) fn observation(&self) -> (Option<NetworkCapabilities>, Option<AnnounceResult>) {
        let report = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        (report.source, report.result())
    }

    pub(super) fn authenticated(
        &self,
        initial: Option<TrackerBatch>,
        protocols: impl IntoIterator<Item = TrackerProtocol>,
    ) {
        let source = std::iter::once(NetworkCapability::OutboundTcp)
            .chain(protocols.into_iter().map(TrackerProtocol::capability))
            .collect();
        let mut report = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if report.initial != initial {
            // A reused ordinal can now denote a different tracker. Only
            // the immutable metadata batch still owns its observations.
            report
                .slots
                .retain(|(slot, _)| matches!(slot, TrackerSlot::Metadata(_)));
            report.initial = initial;
        }
        report.source = Some(source);
        report.keys_locked = false;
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
            Ok(AnnounceProgress::WaitingForInterval(delay)) => {
                let Some(until) = Instant::now().checked_add(*delay) else {
                    return;
                };
                Response::Waiting(until)
            }
            Ok(AnnounceProgress::Deferred(_)) => {
                let mut report = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                report
                    .slots
                    .retain(|(key, value)| *key != slot || !matches!(value, Response::Waiting(_)));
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
