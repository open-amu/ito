//! A sample belongs to a single live binding. Readback does not pump,
//! change authorization or consume a pending native disk request.

use super::{Binding, Libtorrent, ManagedWrite, Result};
use ito_lt_sys::DiskStats;

impl<W: ManagedWrite> Libtorrent<W> {
    /// Enable cumulative disk counters on first use. Sampling work already in
    /// progress can omit its start. Observe before the first transfer for a
    /// complete interval. Closing the writer discards all diagnostics.
    pub fn disk_stats(&self, binding: Binding) -> Result<DiskStats> {
        self.call(move |owner| {
            let live = owner.lifetime.access(binding)?;
            Ok(live.native.disk_stats()?)
        })?
    }
}

use std::time::Instant;

/// Per-binding owner diagnostics after the first [Libtorrent::owner_turns].
/// Counts only completed service pages. Durations are monotonic wall time,
/// including synchronous disk waits, and saturate at u64::MAX nanoseconds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnerTurns {
    /// Exact histogram by number of disk requests processed, including idle polls.
    pub batches: [u64; 65],
    /// Sum of start-to-start intervals between completed turns.
    pub interval_ns: u64,
    /// Longest start-to-start interval.
    pub peak_interval_ns: u64,
    /// Total time servicing requests and advancing native state on their owner.
    pub service_ns: u64,
    /// Longest complete service turn.
    pub peak_service_ns: u64,
}

pub(super) struct Accumulator {
    previous: Option<Instant>,
    turns: OwnerTurns,
}

impl Accumulator {
    fn new() -> Self {
        Self {
            previous: None,
            turns: OwnerTurns {
                batches: [0; 65],
                interval_ns: 0,
                peak_interval_ns: 0,
                service_ns: 0,
                peak_service_ns: 0,
            },
        }
    }

    pub(super) fn observe(&mut self, start: Instant, end: Instant, batch: usize) {
        let nanos =
            |a, b| u64::try_from(Instant::duration_since(&a, b).as_nanos()).unwrap_or(u64::MAX);
        let turns = &mut self.turns;
        turns.batches[batch] = turns.batches[batch].saturating_add(1);
        let service = nanos(end, start);
        turns.service_ns = turns.service_ns.saturating_add(service);
        turns.peak_service_ns = turns.peak_service_ns.max(service);
        if let Some(previous) = self.previous.replace(start) {
            let interval = nanos(start, previous);
            turns.interval_ns = turns.interval_ns.saturating_add(interval);
            turns.peak_interval_ns = turns.peak_interval_ns.max(interval);
        }
    }
}

impl<W: ManagedWrite> Libtorrent<W> {
    /// Enable owner-turn accounting on first call without pumping the disk.
    /// Subsequent reads return cumulative counters. Closing the binding
    /// discards the fixed histogram. A stale binding cannot reactivate it.
    pub fn owner_turns(&self, binding: Binding) -> Result<OwnerTurns> {
        self.call(move |owner| {
            let live = owner.lifetime.access(binding)?;
            let clock = live
                .turns
                .get_or_insert_with(|| Box::new(Accumulator::new()));
            Ok(clock.turns.clone())
        })?
    }
}

#[cfg(test)]
mod tests;
