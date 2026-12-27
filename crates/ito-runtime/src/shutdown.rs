//! A dedicated shutdown path can seal a saturated profile. A timeout
//! preserves the dirty marker, original claims and every durable obligation.

mod closing;
pub(crate) use closing::Closing;
mod managed;
pub use managed::ManagedShutdown;

use std::time::{Duration, Instant};

use ito_ports::{
    shutdown::{ShutdownParticipant, ShutdownProof, ShutdownStore},
    store::{History, StoreFailure},
};

use crate::scheduler::Scheduler;

/// The host either confirmed every step or must treat the profile as dirty.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShutdownState {
    /// Final watermark committed and ownership released.
    Clean,
    /// A managed driver or file guard is not ready. Reuse this coordinator
    /// on the next host turn, without treating this as a missed deadline.
    Pending,
    /// Admissions remain sealed. Retain all resources for a retry or crash recovery.
    TimedOut,
}

/// One coordinator per open host, borrowed for the lifetime of its resources.
/// No shutdown job competes with normal or urgent work. Dropping the
/// coordinator does not certify a clean shutdown.
pub struct Shutdown<'a, S, P: ?Sized> {
    store: &'a S,
    history: History,
    scheduler: &'a Scheduler,
    participant: &'a P,
    phase: Phase,
}

#[derive(Clone, Copy)]
enum Phase {
    Open,
    Draining,
    Clean,
}

impl<'a, S: ShutdownStore, P: ShutdownParticipant + ?Sized> Shutdown<'a, S, P> {
    /// Share the scheduler used by every endpoint and worker of this host.
    pub fn new(
        store: &'a S,
        history: History,
        scheduler: &'a Scheduler,
        participant: &'a P,
    ) -> Self {
        Self {
            store,
            history,
            scheduler,
            participant,
            phase: Phase::Open,
        }
    }

    /// Stop admission before signalling external resources, then drain calls
    /// and pending responses. No callback runs under a scheduler lock.
    /// Timeout is retryable. A successful close is idempotent.
    pub fn close(&mut self, timeout: Duration) -> Result<ShutdownState, StoreFailure> {
        self.close_with_proofs(timeout, &[])
    }

    /// End a profile with externally coordinated file writers. Keep each
    /// drain lease alive through retries. The store rejects incomplete sets.
    pub fn close_with_proofs(
        &mut self,
        timeout: Duration,
        proofs: &[ShutdownProof<'_>],
    ) -> Result<ShutdownState, StoreFailure> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or(StoreFailure::OutOfRange)?;
        let remaining = || deadline.saturating_duration_since(Instant::now());
        match self.phase {
            Phase::Clean => return Ok(ShutdownState::Clean),
            Phase::Open => {
                self.store.check_history(self.history)?;
                self.scheduler.seal()?;
                self.phase = Phase::Draining;
            }
            Phase::Draining => {}
        }

        self.participant.stop_reads()?;
        self.participant.pause_drivers()?;
        if !self.scheduler.drain(remaining())?
            || remaining().is_zero()
            || !self.participant.finish(remaining())?
            || remaining().is_zero()
            || !self
                .store
                .finish_managed(self.history, proofs, remaining())?
        {
            return Ok(ShutdownState::TimedOut);
        }
        self.phase = Phase::Clean;
        Ok(ShutdownState::Clean)
    }
}
