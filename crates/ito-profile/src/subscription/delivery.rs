//! Each subscriber keeps its own pace. No timer runs between calls, and
//! an idle profile retains the normal durable poll timeout.

use crate::status::{Latest, Recent};
use std::time::{Duration, Instant};

pub(super) const INTERVAL: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Delivery {
    after: u64,
    last: Option<Instant>,
}

impl Delivery {
    fn remaining(&self, now: Instant) -> Duration {
        self.last.map_or(Duration::ZERO, |last| {
            INTERVAL.saturating_sub(now.saturating_duration_since(last))
        })
    }

    pub(super) fn wait(
        &self,
        timeout: Duration,
        live: bool,
        recent: &Recent,
        now: Instant,
    ) -> Duration {
        if recent.changed(self.after) {
            timeout.min(self.remaining(now))
        } else if live {
            timeout.min(INTERVAL)
        } else {
            timeout
        }
    }

    pub(super) fn take(&mut self, recent: &Recent, now: Instant) -> Vec<Latest> {
        if self.remaining(now).is_zero() {
            recent.since(&mut self.after)
        } else {
            Vec::new()
        }
    }

    pub(super) fn delivered(&mut self, now: Instant) {
        self.last = Some(now);
    }
}

#[cfg(test)]
mod tests;
