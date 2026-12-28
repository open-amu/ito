//! Count damaged writers across handoffs of a single intent.

use super::{Parked, Report};
use std::time::{Duration, Instant};

// The two preceding retirements suffice to detect a third in a rolling
// minute. Elapsed time alone never unblocks a suspended task.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) struct DamageWindow([Option<Instant>; 2]);

impl DamageWindow {
    pub(super) fn record(&mut self, now: Instant) -> Report {
        let [first, last] = self.0;
        self.0 = [last, Some(now)];
        if first.is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(60)) {
            Report::Waiting(Parked::Damaged)
        } else {
            let repeated =
                last.is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(60));
            Report::Waiting(Parked::Recheck {
                since: now,
                delay: Duration::from_secs(if repeated { 2 } else { 1 }),
            })
        }
    }
}
