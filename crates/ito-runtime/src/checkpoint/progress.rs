//! Retain one bounded observation per worker. Neither waiting nor inheriting
//! a driver's cursor is evidence that this worker completed a candidate.

use super::{Binding, Checkpoints, StoreFailure, WorkerError};
use ito_domain::RetirementCompletion;
use std::time::Duration;

/// Latest outcome of a recheck turn. A pending driver call is ordinary
/// progress. Only a failed turn requires a scheduling or recovery decision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecheckState {
    /// One candidate settled. Schedule the next turn, including the final seal.
    Advancing,
    /// Poll the same submission. Never submit a second copy on a timeout.
    Waiting {
        /// Zero-based logical piece in the installed manifest.
        piece_index: u32,
    },
    /// The last turn failed. Resolve the cause before retrying this worker.
    Blocked {
        /// Same diagnostic as the failed [Checkpoints::recheck] call.
        cause: WorkerError,
        /// Elapsed time at which this continuous occurrence of the cause began.
        since: Duration,
    },
    /// The replacement checkpoint is sealed. The elapsed time is final.
    Complete,
}

/// In-memory diagnostics for one binding on one worker. These values grant
/// no possession or playback rights and are never part of a checkpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecheckProgress {
    /// Full writer identity, including its execution and session epoch.
    pub binding: Binding,
    /// Monotonic time since this worker started inspecting the binding.
    /// Includes time between polls and freezes when the checkpoint is sealed.
    pub elapsed: Duration,
    /// Logical bytes of settled candidates, including rejected ones, boundary
    /// bytes and padding. This is neither physical I/O nor downloaded traffic.
    /// A new worker starts at zero even if the driver has an existing cursor.
    pub checked_bytes: u64,
    /// Candidate bytes assigned to this worker, including any missing
    /// pieces. Zero until a candidate set is available.
    pub wanted_bytes: u64,
    /// Current wait, unresolved failure or progress toward sealing.
    pub phase: RecheckState,
}

impl RecheckProgress {
    /// Time spent on the current uninterrupted failure. A normal pending
    /// verification has no such duration.
    pub fn blocked_for(&self) -> Option<Duration> {
        if let RecheckState::Blocked { since, .. } = self.phase {
            Some(self.elapsed.saturating_sub(since))
        } else {
            None
        }
    }
}

impl<S, R: ?Sized> Checkpoints<'_, S, R> {
    /// Read the current or most recently completed recheck without accessing
    /// storage, polling a driver or retaining its budget. Returns None before
    /// the first turn. Dropping this worker discards the observation.
    pub fn recheck_progress(&self) -> Option<RecheckProgress> {
        self.measurement
            .as_ref()
            .map(|measurement| measurement.snapshot(self.clock.elapsed()))
    }
}

pub(super) enum Turn {
    Waiting(u32),
    Checked(u64),
    Missing { bytes: u64, allowance: u64 },
    Complete,
}

pub(super) struct Measurement {
    start: Duration,
    latest: RecheckProgress,
    missing_bytes: u64,
    retirement: RetirementCompletion,
}

impl Measurement {
    pub(super) fn new(binding: Binding, start: Duration) -> Self {
        Self {
            start,
            missing_bytes: 0,
            retirement: RetirementCompletion::Preserve,
            latest: RecheckProgress {
                binding,
                elapsed: Duration::ZERO,
                checked_bytes: 0,
                wanted_bytes: 0,
                phase: RecheckState::Advancing,
            },
        }
    }

    pub(super) fn retirement(&self, binding: Binding, rechecking: bool) -> RetirementCompletion {
        if rechecking
            && self.latest.binding == binding
            && self.latest.phase != RecheckState::Complete
        {
            self.retirement
        } else {
            RetirementCompletion::Preserve
        }
    }

    fn snapshot(&self, now: Duration) -> RecheckProgress {
        let mut current = self.latest.clone();
        if current.phase != RecheckState::Complete {
            current.elapsed = now.saturating_sub(self.start);
        }
        current
    }

    pub(super) fn record(
        &mut self,
        binding: Binding,
        start: Duration,
        end: Duration,
        wanted: u64,
        turn: Result<Turn, WorkerError>,
    ) -> Result<bool, WorkerError> {
        if binding == self.latest.binding
            && self.latest.phase == RecheckState::Complete
            && matches!(turn, Ok(Turn::Complete))
        {
            return Ok(true);
        }
        if self.latest.binding != binding || self.latest.phase == RecheckState::Complete {
            *self = Self::new(binding, start);
        }
        // Reloading a cursor after an intent edit excludes settled pieces.
        // Keep the worker's original total through retries and the seal.
        self.latest.wanted_bytes = self.latest.wanted_bytes.max(wanted);
        self.latest.elapsed = end.saturating_sub(self.start);
        // The cursor can be released on an intent edit or a failed scan.
        // Its contrary evidence must survive until this binding is retired.
        if matches!(turn, Err(WorkerError::MetainfoUnconfirmed(_))) {
            self.retirement = RetirementCompletion::Discard;
        }
        match turn.and_then(|result| self.apply(result)) {
            Ok(phase) => {
                self.latest.phase = phase;
                Ok(self.latest.phase == RecheckState::Complete)
            }
            Err(error) => {
                let since = if let RecheckState::Blocked { cause, since } = &self.latest.phase
                    && *cause == error
                {
                    *since
                } else {
                    self.latest.elapsed
                };
                self.latest.phase = RecheckState::Blocked {
                    cause: error.clone(),
                    since,
                };
                Err(error)
            }
        }
    }

    fn apply(&mut self, turn: Turn) -> Result<RecheckState, WorkerError> {
        match turn {
            Turn::Waiting(piece_index) => Ok(RecheckState::Waiting { piece_index }),
            Turn::Checked(bytes) | Turn::Missing { bytes, .. } => {
                let checked = self
                    .latest
                    .checked_bytes
                    .checked_add(bytes)
                    .ok_or(StoreFailure::OutOfRange)?;
                if let Turn::Missing { allowance, .. } = turn {
                    self.missing_bytes = self
                        .missing_bytes
                        .checked_add(bytes)
                        .ok_or(StoreFailure::OutOfRange)?;
                    if self.missing_bytes > allowance {
                        self.retirement = RetirementCompletion::Discard;
                    }
                }
                self.latest.checked_bytes = checked;
                Ok(RecheckState::Advancing)
            }
            Turn::Complete => Ok(RecheckState::Complete),
        }
    }
}

#[cfg(test)]
mod tests;
