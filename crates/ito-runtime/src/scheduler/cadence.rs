//! Coalesce progress signals across all workers of the open profile.
//! A running sample holds only a marker, never the scheduler mutex.

use super::Scheduler;
use crate::WorkerError;
use ito_domain::Binding;
use ito_ports::{clock::MonotonicClock, store::StoreFailure};
use std::{sync::PoisonError, time::Duration};

#[derive(Default)]
pub(super) struct Cadence(Vec<Entry>);

struct Entry {
    binding: Binding,
    // None reserves the identity until the driver and commit have returned.
    next: Option<Duration>,
}

struct Sampling<'a> {
    scheduler: &'a Scheduler,
    binding: Binding,
    next: Duration,
}

impl Drop for Sampling<'_> {
    fn drop(&mut self) {
        let mut table = self
            .scheduler
            .0
            .cadence
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(item) = table
            .0
            .iter_mut()
            .find(|entry| entry.binding == self.binding)
        {
            item.next = Some(self.next);
        }
    }
}

impl Scheduler {
    /// Return a delay without touching the store or driver. A busy disk
    /// gets a shorter retry interval, never a second in-flight inspection.
    pub(crate) fn periodic<T>(
        &self,
        binding: Binding,
        clock: &dyn MonotonicClock,
        defer: impl FnOnce(Duration) -> T,
        capture: impl FnOnce() -> Result<Option<T>, WorkerError>,
    ) -> Result<T, WorkerError> {
        if self.ledger()?.sealed {
            return Err(StoreFailure::Closed.into());
        }
        let now = clock.elapsed();
        {
            let mut table = self.0.cadence.lock().map_err(|_| StoreFailure::Closed)?;
            table
                .0
                .retain(|item| item.next.is_none_or(|next| next > now));
            if let Some(item) = table.0.iter().find(|item| item.binding == binding) {
                let next = item.next.ok_or(StoreFailure::Busy)?;
                drop(table);
                return Ok(defer(next.saturating_sub(now)));
            }
            // Evict only expired entries. Churn must not bypass a cooldown.
            if table.0.len() >= self.0.limits.total.messages {
                return Err(StoreFailure::Busy.into());
            }
            table.0.push(Entry {
                binding,
                next: None,
            });
        }
        let mut turn = Sampling {
            scheduler: self,
            binding,
            next: now,
        };
        let result = capture();
        // A lost acknowledgement may already have appended WAL frames.
        // Resolve it by reading the committed record on the next due turn.
        let delay = match &result {
            Ok(Some(_)) | Err(WorkerError::Storage(StoreFailure::OutcomeUnknown)) => {
                Duration::from_secs(30)
            }
            // Contention before driver admission has no commit to reconcile.
            Ok(None) | Err(_) => Duration::from_secs(1),
        };
        turn.next = clock.elapsed().max(now).saturating_add(delay);
        result.map(|captured| captured.unwrap_or_else(|| defer(delay)))
    }
}
