//! Empty polls still occupy the owner. Distinguish their cost from a full batch.

use super::{Accumulator, Instant};
use std::time::Duration;

#[test]
fn service_time_and_start_intervals_do_not_count_idle_time_twice() {
    let mut accounting = Accumulator::new();
    let start = Instant::now();
    let at = |n| start + Duration::from_nanos(n);
    accounting.observe(at(0), at(5), 0);
    accounting.observe(at(10), at(18), 64);
    accounting.observe(at(21), at(23), 0);
    let totals = accounting.turns;
    assert_eq!(totals.batches[0], 2);
    assert_eq!(totals.batches[64], 1);
    assert_eq!(totals.batches.iter().sum::<u64>(), 3);
    assert_eq!((totals.service_ns, totals.peak_service_ns), (15, 8));
    assert_eq!((totals.interval_ns, totals.peak_interval_ns), (21, 11));
}

#[test]
fn saturated_counters_do_not_wrap() {
    let mut accounting = Accumulator::new();
    accounting.turns.batches[1] = u64::MAX;
    accounting.turns.service_ns = u64::MAX;
    let start = Instant::now();
    accounting.observe(start, start + Duration::from_nanos(1), 1);
    assert_eq!(accounting.turns.batches[1], u64::MAX);
    assert_eq!(accounting.turns.service_ns, u64::MAX);
}
