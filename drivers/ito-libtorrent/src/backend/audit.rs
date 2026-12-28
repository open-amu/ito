//! A host can inspect the same control repeatedly. Pace only the file
//! audit, keeping both native progress and owner cancellation responsive.

use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(super) struct AuditRetry {
    since: Instant,
    delay: Duration,
}

impl AuditRetry {
    pub(super) fn first(now: Instant) -> Self {
        Self {
            since: now,
            delay: Duration::from_millis(10),
        }
    }

    // Only a due attempt can start another interval.
    pub(super) fn next(self, now: Instant) -> Option<Self> {
        (now.saturating_duration_since(self.since) >= self.delay).then(|| Self {
            since: now,
            delay: self.delay.saturating_mul(2).min(Duration::from_secs(1)),
        })
    }
}
