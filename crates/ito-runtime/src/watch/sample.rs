//! A slow consumer loses intermediate progress, never durable revisions.

use std::time::Duration;

use ito_domain::TaskId;

const MAX_TASKS: usize = 64;
const INTERVAL: Duration = Duration::from_millis(250);

/// Host-observed transient progress. A repeated observation can serve as a
/// heartbeat. Samples never constitute writer evidence or advance a cursor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sample {
    /// Identity verified against ownership and the subscription filter.
    pub task: TaskId,
    /// Observed transfer rate.
    pub bytes_per_second: u64,
    /// Observed number of peers.
    pub peers: u32,
}

#[derive(Default)]
pub(super) struct Samples {
    latest: Vec<Sample>,
    delivered_at: Option<Duration>,
}

impl Samples {
    pub(super) fn offer(&mut self, sample: Sample) {
        self.latest.retain(|old| old.task != sample.task);
        if self.latest.len() == MAX_TASKS {
            self.latest.remove(0);
        }
        self.latest.push(sample);
    }

    pub(super) fn take(&mut self, now: Duration) -> Vec<Sample> {
        if self.latest.is_empty()
            || self
                .delivered_at
                .is_some_and(|last| now.saturating_sub(last) < INTERVAL)
        {
            return Vec::new();
        }
        self.delivered_at = Some(now);
        std::mem::take(&mut self.latest)
    }
}
