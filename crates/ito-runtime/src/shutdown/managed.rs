//! One ordered shutdown of the host's managed writers. Stop admissions
//! before signalling sessions. Retain every drain guard through COMMIT.

mod admission;
mod writer;

use super::ShutdownState;
use crate::{
    Checkpoints, WorkerError,
    files::group_bytes,
    routing::resolve,
    scheduler::{Scheduler, ShutdownBudget},
};
use ito_domain::Binding;
use ito_ports::{
    checkpoint::CheckpointStore,
    clock::MonotonicClock,
    files::FileRoot,
    session::DriverResolver,
    shutdown::{ShutdownDriver, ShutdownProof, ShutdownStore},
    store::{History, StoreFailure},
};
use std::time::{Duration, Instant};
use writer::Writer;

/// Supply every active file writer for this profile and its registered
/// root. Cancel host subscriptions and close playback readers on shutdown.
/// Keep this coordinator alive across retries, including an unknown commit.
/// A dropped coordinator can never certify the final watermark.
pub struct ManagedShutdown<'a, S, R: ?Sized, F: FileRoot> {
    store: &'a S,
    history: History,
    scheduler: &'a Scheduler,
    drivers: &'a R,
    clock: &'a dyn MonotonicClock,
    writers: Vec<Writer<'a, F>>,
    phase: Phase,
}

enum Phase {
    Open,
    Draining,
    Retiring(ShutdownBudget),
    Clean,
}

impl<
    'a,
    S: CheckpointStore + ShutdownStore,
    R: DriverResolver<Driver: ShutdownDriver> + ?Sized,
    F: FileRoot,
> ManagedShutdown<'a, S, R, F>
{
    /// Make one cooperative pass. Pending indicates an asynchronous pause,
    /// close or drain. Retry with backoff on the same coordinator. Sessions
    /// that already closed are never asked to sample or close again.
    pub fn close(&mut self, timeout: Duration) -> Result<ShutdownState, WorkerError> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or(StoreFailure::OutOfRange)?;
        let remaining = || deadline.saturating_duration_since(Instant::now());
        match self.phase {
            Phase::Clean => return Ok(ShutdownState::Clean),
            Phase::Open => {
                self.store.check_history(self.history)?;
                for writer in &self.writers {
                    writer.check(self.store, self.history)?;
                    resolve(self.drivers, writer.binding.attempt.execution.session)?;
                }
                self.check_groups()?;
                self.scheduler.seal()?;
                self.phase = Phase::Draining;
            }
            Phase::Draining | Phase::Retiring(_) => {}
        }
        // Signal all sessions before waiting for any one of them.
        let mut ready = true;
        let mut failure = None;
        for writer in &mut self.writers {
            match writer.pause(self.drivers, self.history) {
                Ok(done) => ready &= done,
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        if remaining().is_zero() {
            return Ok(ShutdownState::TimedOut);
        }
        if !ready {
            return Ok(ShutdownState::Pending);
        }
        if !self.scheduler.drain(remaining())? || remaining().is_zero() {
            return Ok(ShutdownState::TimedOut);
        }
        if matches!(self.phase, Phase::Draining) {
            self.check_groups()?;
            self.phase = Phase::Retiring(self.reserve()?);
        }
        let Phase::Retiring(budget) = &self.phase else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        let worker = Checkpoints::new(
            self.store,
            self.history,
            self.drivers,
            &budget.workspace,
            self.clock,
        );
        for writer in &mut self.writers {
            if remaining().is_zero() {
                return Ok(ShutdownState::TimedOut);
            }
            match writer.retire(self.store, self.history, self.drivers, &worker, deadline) {
                Ok(done) => ready &= done,
                Err(WorkerError::Storage(StoreFailure::Busy)) => ready = false,
                Err(error) => return Err(error),
            }
        }
        if remaining().is_zero() {
            return Ok(ShutdownState::TimedOut);
        }
        if !ready {
            return Ok(ShutdownState::Pending);
        }
        let proofs = self
            .writers
            .iter()
            .map(Writer::proof)
            .collect::<Result<Vec<_>, _>>()?;
        if !self
            .store
            .finish_managed(self.history, &proofs, remaining())?
        {
            return Ok(ShutdownState::TimedOut);
        }
        drop(proofs);
        self.writers.clear();
        self.phase = Phase::Clean;
        Ok(ShutdownState::Clean)
    }

    fn reserve(&self) -> Result<ShutdownBudget, WorkerError> {
        // Include retained guards, proof references, and the writer's copy.
        let mut bytes = self
            .writers
            .capacity()
            .checked_mul(size_of::<Writer<'_, F>>())
            .ok_or(StoreFailure::OutOfRange)?;
        for writer in &self.writers {
            let count = self
                .store
                .target_count(self.history, writer.binding.attempt.execution.task)?;
            let group = group_bytes(count)?;
            bytes = bytes
                .checked_add(group)
                .and_then(|n| n.checked_add(3 * size_of::<ShutdownProof<'_>>()))
                .ok_or(StoreFailure::OutOfRange)?;
        }
        Ok(self.scheduler.shutdown_budget(bytes)?)
    }
}
