//! A task counts only deltas witnessed on the same binding. The caller supplies
//! monotonic readings and evidence of eligibility throughout each interval.

mod conditions;
mod goal;
mod measurement;
mod meter;
mod policy;
mod rebuild;

pub use goal::{SharingCondition, SharingDecision, SharingGoal, SharingRule};
use measurement::Measurement;
pub use policy::SharingPolicy;
pub use rebuild::SharingGaps;

use crate::{Binding, DomainError};

/// Atomic sample of both native cumulative counters, taken before delivery.
/// The monotonic clock belongs to this binding and orders all of its samples.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SharingSample {
    /// Verified source of both counters.
    pub binding: Binding,
    /// Milliseconds on the source clock. Coalesce readings at the same tick.
    pub monotonic_ms: u64,
    /// Cumulative bytes received on this binding.
    pub downloaded_bytes: u64,
    /// Cumulative bytes sent on this binding.
    pub uploaded_bytes: u64,
}

/// Evidence for the half-open interval ending at a new sample. Both endpoints
/// being active alone cannot prove that a pause or suspension did not intervene.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharingInterval {
    /// Continuously eligible from the named previous tick, even at zero speed.
    ActiveSince(u64),
    /// Known ineligible, including an observed pause.
    Inactive,
    /// A gap such as sleep whose duration cannot be credited.
    Unknown,
}

/// Confirmed totals and the only sample eligible to start the next interval.
/// No method reads a clock or writes a checkpoint.
///
/// ```
/// use ito_domain::SharingStats;
/// fn inspect(stats: &SharingStats) { let _ = stats.last_sample(); }
/// ```
///
/// ```compile_fail
/// use ito_domain::SharingStats;
/// fn inspect(stats: &SharingStats) { let _ = stats.last_sample(); }
/// fn forge(stats: &mut SharingStats) { stats.last.monotonic_ms = 0; }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SharingStats {
    last: SharingSample,
    download: Measurement,
    upload: Measurement,
    active: Measurement,
    origin: TimeOrigin,
    active_counter_ms: u64,
}

// After backup activation a surviving writer can keep its counters while
// the replacement host starts a different monotonic clock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TimeOrigin {
    Binding,
    RestoredHost,
}

impl SharingStats {
    /// Begin accounting at a known baseline. Older native traffic is excluded.
    pub fn new(baseline: SharingSample) -> Self {
        Self {
            last: baseline,
            download: Measurement::ZERO,
            upload: Measurement::ZERO,
            active: Measurement::ZERO,
            origin: TimeOrigin::Binding,
            active_counter_ms: 0,
        }
    }

    /// The last accepted sample, including the binding and the current baseline.
    pub fn last_sample(&self) -> &SharingSample {
        &self.last
    }

    /// Confirmed downloads. A lower bound if the counter has gaps.
    pub fn downloaded_bytes(&self) -> u64 {
        self.download.total()
    }

    /// Confirmed uploads. A lower bound if the counter has gaps.
    pub fn uploaded_bytes(&self) -> u64 {
        self.upload.total()
    }

    /// Confirmed active time in milliseconds, excluding all unknown intervals.
    pub fn active_ms(&self) -> u64 {
        self.active.total()
    }

    /// Whether both native totals and active time are free of gaps.
    pub fn is_complete(&self) -> bool {
        self.upload.is_complete() && self.download.is_complete() && self.active.is_complete()
    }

    /// Exact upload numerator and download denominator. An unknown counter
    /// or zero denominator leaves the ratio undefined.
    pub fn ratio(&self) -> Option<(u64, u64)> {
        (self.upload.is_complete() && self.download.is_complete() && self.downloaded_bytes() > 0)
            .then(|| (self.uploaded_bytes(), self.downloaded_bytes()))
    }

    /// Apply a newer reading once. An exact replay is harmless. Discard late
    /// or conflicting samples and request a fresh observation on the same binding.
    pub fn observe(
        &self,
        sample: SharingSample,
        interval: SharingInterval,
    ) -> Result<Self, DomainError> {
        if sample.binding != self.last.binding {
            return Err(DomainError::StaleExecution);
        }
        if sample == self.last {
            return Ok(self.clone());
        }
        if sample.monotonic_ms <= self.last.monotonic_ms {
            return Err(DomainError::StaleSample);
        }
        let active = match interval {
            SharingInterval::ActiveSince(start) => {
                if start != self.last.monotonic_ms {
                    return Err(DomainError::InvalidSharingHistory);
                }
                self.active.advance(start, sample.monotonic_ms)?
            }
            SharingInterval::Inactive => self.active,
            SharingInterval::Unknown => self.active.with_gap(),
        };
        Ok(Self {
            download: self
                .download
                .advance(self.last.downloaded_bytes, sample.downloaded_bytes)?,
            upload: self
                .upload
                .advance(self.last.uploaded_bytes, sample.uploaded_bytes)?,
            active,
            last: sample,
            origin: self.origin,
            active_counter_ms: self.active_counter_ms,
        })
    }

    /// Start a new execution after a confirmed final checkpoint and a known
    /// initial reading. Neither shutdown time nor the initial counters are added.
    pub fn restart(&self, baseline: SharingSample) -> Result<Self, DomainError> {
        let old = self.last.binding.attempt.execution;
        let new = baseline.binding.attempt.execution;
        if self.last.binding.id == baseline.binding.id
            || old.task != new.task
            || old.id == new.id
            || old.session == new.session
            || old.generation.get() >= new.generation.get()
        {
            return Err(DomainError::StaleExecution);
        }
        Ok(Self {
            last: baseline,
            origin: TimeOrigin::Binding,
            active_counter_ms: 0,
            ..self.clone()
        })
    }

    /// Restart after a crash or from an unknown initial counter history.
    /// The unobserved tail cannot be reconstructed by later native readings.
    pub fn restart_with_gap(&self, baseline: SharingSample) -> Result<Self, DomainError> {
        Ok(self.restart(baseline)?.with_gap())
    }

    /// Treat all totals as lower bounds after an unobserved interval,
    /// even when admission has yet to assign a new writer.
    pub fn with_gap(self) -> Self {
        Self {
            download: self.download.with_gap(),
            upload: self.upload.with_gap(),
            active: self.active.with_gap(),
            ..self
        }
    }
}

#[cfg(test)]
mod tests;
