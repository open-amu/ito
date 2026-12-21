//! A stored baseline must preserve every independently uncertain interval.
//! Only the first execution can be bounded by its current clock and counters.

use super::{DomainError, Measurement, SharingSample, SharingStats, TimeOrigin};

/// A true field means the corresponding total is only a lower bound.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SharingGaps {
    /// At least one interval lost its download delta.
    pub download: bool,
    /// At least one interval lost its upload delta.
    pub upload: bool,
    /// At least one interval lost its active time.
    pub active: bool,
}

impl SharingStats {
    /// Export the three independent qualifications alongside the totals.
    pub fn gaps(&self) -> SharingGaps {
        SharingGaps {
            download: !self.download.is_complete(),
            upload: !self.upload.is_complete(),
            active: !self.active.is_complete(),
        }
    }

    /// A survey proved the same writer is still present after activating
    /// a backup. Keep its original counters, never its old clock or certainty.
    /// No elapsed interval across this boundary can be credited.
    pub fn after_restore(&self) -> Self {
        let mut last = self.last.clone();
        last.monotonic_ms = 0;
        let mut restored = Self::rebuild_restored(
            last,
            self.download.total(),
            self.upload.total(),
            self.active.total(),
        );
        restored.active_counter_ms = self.active_counter_ms;
        restored
    }

    /// Whether host time was reset within this binding. All three totals
    /// then remain lower bounds regardless of the new host's uptime.
    pub fn clock_rebased(&self) -> bool {
        self.origin == TimeOrigin::RestoredHost
    }

    /// Rebuild lower bounds after a verified backup activation. The previous
    /// host's active time may exceed the entire current host lifetime.
    pub fn rebuild_restored(
        last: SharingSample,
        downloaded_bytes: u64,
        uploaded_bytes: u64,
        active_ms: u64,
    ) -> Self {
        Self {
            last,
            download: Measurement::LowerBound(downloaded_bytes),
            upload: Measurement::LowerBound(uploaded_bytes),
            active: Measurement::LowerBound(active_ms),
            active_counter_ms: 0,
            origin: TimeOrigin::RestoredHost,
        }
    }

    /// Rebuild a checkpoint after checking the binding and its execution
    /// lineage. Reject impossible totals. A subsequent crash still requires
    /// [Self::restart_with_gap] on the replacement binding.
    pub fn rebuild(
        last: SharingSample,
        downloaded_bytes: u64,
        uploaded_bytes: u64,
        active_ms: u64,
        gaps: SharingGaps,
    ) -> Result<Self, DomainError> {
        if last.binding.attempt.execution.generation.get() == 1 {
            let tick = last.monotonic_ms;
            check_active(tick, active_ms, gaps.active)?;
            check_counter(tick, downloaded_bytes, last.downloaded_bytes, gaps.download)?;
            check_counter(tick, uploaded_bytes, last.uploaded_bytes, gaps.upload)?;
        }
        Ok(Self {
            last,
            download: measurement(downloaded_bytes, gaps.download),
            upload: measurement(uploaded_bytes, gaps.upload),
            active: measurement(active_ms, gaps.active),
            active_counter_ms: 0,
            origin: TimeOrigin::Binding,
        })
    }
}

fn measurement(total: u64, gap: bool) -> Measurement {
    if gap {
        Measurement::LowerBound(total)
    } else {
        Measurement::Exact(total)
    }
}

// Even one reset consumes a tick that cannot be credited to a proven
// interval. Apply this same limit before publishing and when decoding.
pub(super) fn check_active(tick: u64, total: u64, gap: bool) -> Result<(), DomainError> {
    if total > tick || (gap && total == tick) {
        return Err(DomainError::InvalidSharingHistory);
    }
    Ok(())
}

fn check_counter(tick: u64, total: u64, last: u64, gap: bool) -> Result<(), DomainError> {
    // Each reset and each positive delta requires a separate advance.
    // A reset cannot itself reach the largest possible counter.
    let advances = u64::from(gap) + u64::from(total > 0);
    if advances > tick || (!gap && total > last) || (gap && total == 0 && last == u64::MAX) {
        return Err(DomainError::InvalidSharingHistory);
    }
    Ok(())
}
