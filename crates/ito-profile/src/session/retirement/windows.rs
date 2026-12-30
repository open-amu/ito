//! Windows can wake all eight retiring sessions together. They contend for
//! one drain slot, so equal retries can spend the entire close deadline waiting.

use ito_domain::TaskId;
use std::{
    hash::{BuildHasher, RandomState},
    time::Duration,
};

pub(super) fn close_delay(task: TaskId, delay: Duration) -> Duration {
    // A fresh seed also separates workers after the exponential delay
    // reaches its cap. Keep at least half the delay on persistent failures.
    jitter(delay, RandomState::new().hash_one(task))
}

fn jitter(delay: Duration, sample: u64) -> Duration {
    delay - (delay / 32) * (sample % 17) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contention_spreads_close_retries_within_the_existing_delay() {
        for delay in [Duration::from_millis(10), Duration::from_secs(1)] {
            let waits: std::collections::BTreeSet<_> =
                (0..=16).map(|sample| jitter(delay, sample)).collect();
            assert_eq!(waits.len(), 17);
            assert_eq!(waits.first(), Some(&(delay / 2)));
            assert_eq!(waits.last(), Some(&delay));
        }
    }
}
