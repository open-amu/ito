//! Only the worker advances this counter. An odd value covers the entire
//! job, including cleanup, COMMIT, readback and any lost acknowledgement.

use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
pub(super) struct Generation(AtomicU64);

impl Generation {
    pub(super) fn idle(&self) -> Option<u64> {
        let value = self.0.load(Ordering::Acquire);
        value.is_multiple_of(2).then_some(value)
    }

    pub(super) fn run<T>(&self, job: impl FnOnce() -> T) -> T {
        self.advance();
        let result = job();
        self.advance();
        result
    }

    fn advance(&self) {
        // MAX is odd. Exhaustion or worker unwind permanently disables
        // reuse without preventing the store from serving full queries.
        let _ = self
            .0
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |old| {
                old.checked_add(1)
            });
    }
}

#[cfg(test)]
mod tests;
