//! One-way gate shared by the host and owner. The host never waits for a
//! native operation. No lock is held across a native or descriptor call.

#[cfg(test)]
mod tests;

use ito_domain::{Binding, Execution};
use ito_ports::store::{History, StoreFailure};
use std::sync::{Mutex, OnceLock, TryLockError};

#[derive(Clone, Copy)]
pub(super) enum Phase {
    Open,
    Requested,
    Pausing,
    Paused,
    PauseAuditFailed,
    AuditFailed,
    Retiring,
    Retired,
    Flushed,
    Closing,
    CloseAuditFailed,
    Closed,
    Failed(StoreFailure),
}

pub(in crate::backend) struct Fence {
    history: History,
    binding: OnceLock<Binding>,
    unreadable: OnceLock<()>,
    phase: Mutex<Phase>,
    // Published under the phase lock. A reader polling without waiting
    // must never revert an observed halt, or hide a later terminal error.
    paused: OnceLock<()>,
    failure: OnceLock<StoreFailure>,
}

impl Fence {
    pub(in crate::backend) fn new(history: History) -> Self {
        Self {
            history,
            binding: OnceLock::new(),
            unreadable: OnceLock::new(),
            phase: Mutex::new(Phase::Open),
            paused: OnceLock::new(),
            failure: OnceLock::new(),
        }
    }

    pub(in crate::backend) fn bind(&self, binding: Binding) {
        // A driver instance owns one execution for its whole lifetime.
        let _ = self.binding.set(binding);
    }

    // Unsealed retirement consumes the live writer and its ticket.
    // Retain the reason independently of the repeated close polls.
    pub(super) fn record_unreadable(&self) {
        let _ = self.unreadable.set(());
    }

    pub(super) fn unreadable(&self, execution: Execution) -> bool {
        self.unreadable.get().is_some()
            && self
                .binding
                .get()
                .is_some_and(|binding| binding.attempt.execution == execution)
    }

    pub(super) fn authorize(&self, history: History, binding: Binding) -> Result<(), StoreFailure> {
        if self.history != history {
            return Err(StoreFailure::WrongEpoch);
        }
        if self.binding.get() != Some(&binding) {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(())
    }

    /// Return true only after the owner has observed the native fence.
    pub(super) fn signal(&self) -> Result<bool, StoreFailure> {
        match self.phase.try_lock() {
            Ok(mut phase) => {
                if matches!(*phase, Phase::Open) {
                    *phase = Phase::Requested;
                }
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Poisoned(_)) => return Err(StoreFailure::Closed),
        }
        match self.failure.get() {
            Some(&error) => Err(error),
            None => Ok(self.paused.get().is_some()),
        }
    }

    // Only a failed final disk audit can enter this branch. A stale
    // grant, wrong history or another driver's error can never enable it.
    pub(in crate::backend) fn audit_failed(&self) {
        if let Ok(mut phase) = self.phase.lock()
            && matches!(*phase, Phase::Paused | Phase::Flushed)
        {
            *phase = Phase::AuditFailed;
        }
    }

    pub(super) fn retire_unsealed(&self) -> Result<bool, StoreFailure> {
        let mut phase = self.phase.lock().map_err(|_| StoreFailure::Closed)?;
        match *phase {
            Phase::PauseAuditFailed | Phase::AuditFailed | Phase::CloseAuditFailed => {
                *phase = Phase::Retiring;
                Ok(false)
            }
            Phase::Retiring => Ok(false),
            Phase::Retired => Ok(true),
            Phase::Failed(error) => Err(error),
            _ => Err(StoreFailure::Unauthorized),
        }
    }

    pub(super) fn close(&self) -> Result<bool, StoreFailure> {
        let mut phase = self.phase.lock().map_err(|_| StoreFailure::Closed)?;
        match *phase {
            Phase::Flushed => {
                *phase = Phase::Closing;
                Ok(false)
            }
            Phase::Closing => Ok(false),
            Phase::Closed => Ok(true),
            Phase::PauseAuditFailed
            | Phase::CloseAuditFailed
            | Phase::Retiring
            | Phase::Retired => Err(StoreFailure::Unauthorized),
            Phase::Failed(error) => Err(error),
            Phase::Open
            | Phase::Requested
            | Phase::Pausing
            | Phase::Paused
            | Phase::AuditFailed => Err(StoreFailure::Busy),
        }
    }

    pub(super) fn phase(&self) -> Phase {
        self.phase
            .lock()
            .map_or(Phase::Failed(StoreFailure::Closed), |phase| *phase)
    }

    pub(super) fn publish(&self, phase: Phase) {
        if let Ok(mut current) = self.phase.lock() {
            match phase {
                Phase::Paused
                | Phase::AuditFailed
                | Phase::Retiring
                | Phase::Retired
                | Phase::Flushed
                | Phase::Closing
                | Phase::Closed => {
                    let _ = self.paused.set(());
                }
                Phase::PauseAuditFailed | Phase::CloseAuditFailed => {
                    let _ = self.failure.set(StoreFailure::Unauthorized);
                }
                Phase::Failed(error) => {
                    let _ = self.failure.set(error);
                }
                Phase::Open | Phase::Requested | Phase::Pausing => {}
            }
            *current = phase;
        }
    }

    pub(in crate::backend) fn fenced(&self) -> bool {
        !matches!(self.phase(), Phase::Open)
    }

    /// A flush started before the host's pause cannot authorize retirement.
    pub(in crate::backend) fn check_capture(&self, flush: bool) -> Result<bool, StoreFailure> {
        match self.phase() {
            Phase::Open => Ok(false),
            Phase::Requested | Phase::Pausing => Err(StoreFailure::Busy),
            Phase::Paused | Phase::AuditFailed | Phase::Flushed if flush => Ok(true),
            Phase::Paused | Phase::AuditFailed | Phase::Flushed => Err(StoreFailure::StalePlan),
            Phase::Closing
            | Phase::Closed
            | Phase::PauseAuditFailed
            | Phase::CloseAuditFailed
            | Phase::Retiring
            | Phase::Retired => Err(StoreFailure::Closed),
            Phase::Failed(error) => Err(error),
        }
    }

    pub(in crate::backend) fn flushed(&self) {
        if let Ok(mut phase) = self.phase.lock()
            && matches!(*phase, Phase::Paused | Phase::AuditFailed)
        {
            *phase = Phase::Flushed;
        }
    }
}
