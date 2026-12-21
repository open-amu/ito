//! Eight of 64 slots remain available for stops, withdrawals and evidence.
//! Four urgent writes at most may overtake the oldest ordinary request.

use std::{
    collections::VecDeque,
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
    time::Instant,
};

use super::Job;
use crate::{Result, StoreError};

#[derive(Default)]
pub(super) struct Queue {
    pending: Mutex<Pending>,
    changed: Condvar,
}

#[derive(Default)]
struct Pending {
    ordinary: VecDeque<Job>,
    urgent: VecDeque<Job>,
    burst: u8,
    phase: Phase,
}

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Open,
    Draining,
    Quiescent,
    Closing,
    Stopped,
}

impl Pending {
    fn next(&mut self) -> Option<Job> {
        if self.burst < 4
            && let Some(job) = self.urgent.pop_front()
        {
            self.burst += 1;
            return Some(job);
        }
        self.burst = 0;
        self.ordinary
            .pop_front()
            .or_else(|| self.urgent.pop_front())
    }
}

impl Queue {
    fn pending(&self) -> Result<MutexGuard<'_, Pending>> {
        self.pending.lock().map_err(|_| StoreError::Closed)
    }

    pub(super) fn check_open(&self) -> Result<()> {
        if self.pending()?.phase != Phase::Open {
            return Err(StoreError::Closed);
        }
        Ok(())
    }

    pub(super) fn push(&self, urgent: bool, job: Job) -> Result<()> {
        let mut pending = self.pending()?;
        if pending.phase != Phase::Open {
            return Err(StoreError::Closed);
        }
        if pending.ordinary.len() + pending.urgent.len() >= 64
            || (!urgent && pending.ordinary.len() >= 56)
        {
            return Err(StoreError::Busy);
        }
        if urgent {
            pending.urgent.push_back(job);
        } else {
            pending.ordinary.push_back(job);
        }
        self.changed.notify_one();
        Ok(())
    }

    pub(super) fn pop(&self) -> Option<Job> {
        let mut pending = self.pending().ok()?;
        loop {
            if let Some(job) = pending.next() {
                return Some(job);
            }
            match pending.phase {
                Phase::Closing | Phase::Stopped => return None,
                Phase::Draining => {
                    pending.phase = Phase::Quiescent;
                    self.changed.notify_all();
                }
                Phase::Open | Phase::Quiescent => {}
            }
            pending = self.changed.wait(pending).ok()?;
        }
    }

    pub(super) fn seal(&self) -> Result<()> {
        let mut pending = self.pending()?;
        match pending.phase {
            Phase::Open => pending.phase = Phase::Draining,
            Phase::Draining | Phase::Quiescent => {}
            Phase::Closing | Phase::Stopped => return Err(StoreError::Closed),
        }
        self.changed.notify_all();
        Ok(())
    }

    pub(super) fn drained(&self, deadline: Instant) -> Result<bool> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let (pending, _) = self
            .changed
            .wait_timeout_while(self.pending()?, remaining, |p| p.phase == Phase::Draining)
            .map_err(|_| StoreError::Closed)?;
        match pending.phase {
            Phase::Quiescent => Ok(true),
            Phase::Draining => Ok(false),
            Phase::Open | Phase::Closing | Phase::Stopped => Err(StoreError::Closed),
        }
    }

    pub(super) fn finish(&self, final_job: Job) -> Result<()> {
        let mut pending = self.pending()?;
        if pending.phase != Phase::Quiescent {
            return Err(StoreError::Closed);
        }
        pending.ordinary.push_back(final_job);
        // A failed final transaction leaves the owner sealed for a retry.
        pending.phase = Phase::Draining;
        self.changed.notify_all();
        Ok(())
    }

    pub(super) fn close(&self) {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if pending.phase != Phase::Stopped {
            pending.phase = Phase::Closing;
        }
        self.changed.notify_all();
    }
}

/// Dropping abandoned jobs disconnects their response channels on unwind.
/// Only the consumer owns this guard, never a submitting thread.
pub(super) struct Consumer<'a>(pub(super) &'a Queue);

impl Drop for Consumer<'_> {
    fn drop(&mut self) {
        let queue = self.0;
        let mut pending = queue.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let abandoned = std::mem::replace(
            &mut *pending,
            Pending {
                phase: Phase::Stopped,
                ..Pending::default()
            },
        );
        queue.changed.notify_all();
        drop(pending);
        drop(abandoned);
    }
}

#[cfg(test)]
mod tests;
