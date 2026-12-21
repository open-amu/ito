//! The native eligibility clock counts verified sharing intervals only.
//! Its origin and resets are independent of the host's sampling clock.

use super::{SharingInterval, SharingSample, SharingStats};
use crate::DomainError;

impl SharingStats {
    /// Last native active reading on this binding. Never carry it into the
    /// next execution, even when cumulative task totals survive the handoff.
    pub fn active_counter_ms(&self) -> u64 {
        self.active_counter_ms
    }

    /// Rebuild the last native reading. Historical records without this
    /// meter use zero. It cannot exceed proven time except after a reset.
    pub fn rebuild_meter(mut self, milliseconds: u64) -> Result<Self, DomainError> {
        if !self.gaps().active && milliseconds > self.active_ms() {
            return Err(DomainError::InvalidSharingHistory);
        }
        if !self.clock_rebased() {
            let tick = self.last.monotonic_ms;
            if milliseconds > tick {
                return Err(DomainError::InvalidSharingHistory);
            }
            if self.last.binding.attempt.execution.generation.get() == 1 {
                super::rebuild::check_active(tick, self.active_ms(), self.gaps().active)?;
            }
        }
        self.active_counter_ms = milliseconds;
        Ok(self)
    }

    /// Credit native deltas exactly once. Repeated observations with no
    /// changes consume no host tick. A later change needs a newer tick.
    /// The driver must exclude pauses, ineligible intervals and sleep.
    pub fn observe_meter(
        &self,
        sample: SharingSample,
        active_ms: u64,
    ) -> Result<Self, DomainError> {
        if sample.binding != self.last.binding {
            return Err(DomainError::StaleExecution);
        }
        if sample.downloaded_bytes == self.last.downloaded_bytes
            && sample.uploaded_bytes == self.last.uploaded_bytes
            && active_ms == self.active_counter_ms
        {
            return Ok(self.clone());
        }
        if sample.monotonic_ms <= self.last.monotonic_ms {
            return Err(DomainError::StaleSample);
        }
        let mut next = self.observe(sample, SharingInterval::Inactive)?;
        next.active = self.active.advance(self.active_counter_ms, active_ms)?;
        next.rebuild_meter(active_ms)
    }
}
