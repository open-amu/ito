//! An observation carries only the confirmed totals and their uncertainty.
//! Writer identity and the baseline needed to accept new samples stay private.

use super::{SharingGaps, SharingStats};

/// Totals for a task at one revision. The default describes a new task
/// before any traffic. An absent observation must stay absent.
///
/// ```
/// use ito_domain::SharingTotals;
/// assert_eq!(SharingTotals::default().ratio(), None);
/// ```
/// ```compile_fail
/// use ito_domain::SharingTotals;
/// fn erase_gaps(totals: &mut SharingTotals) { totals.gaps = Default::default(); }
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SharingTotals {
    downloaded_bytes: u64,
    uploaded_bytes: u64,
    active_ms: u64,
    gaps: SharingGaps,
}

impl SharingStats {
    /// Retain each lower bound independently when publishing progress.
    pub fn totals(&self) -> SharingTotals {
        SharingTotals {
            downloaded_bytes: self.downloaded_bytes(),
            uploaded_bytes: self.uploaded_bytes(),
            active_ms: self.active_ms(),
            gaps: self.gaps(),
        }
    }
}

impl SharingTotals {
    /// Confirmed bytes received across all writers.
    pub fn downloaded_bytes(self) -> u64 {
        self.downloaded_bytes
    }

    /// Confirmed bytes sent across all writers.
    pub fn uploaded_bytes(self) -> u64 {
        self.uploaded_bytes
    }

    /// Proven active sharing time, excluding all unwitnessed intervals.
    pub fn active_ms(self) -> u64 {
        self.active_ms
    }

    /// Which measurements are only lower bounds.
    pub fn gaps(self) -> SharingGaps {
        self.gaps
    }

    /// Whether all three totals are exact.
    pub fn is_complete(self) -> bool {
        !self.gaps.download && !self.gaps.upload && !self.gaps.active
    }

    /// Exact numerator and denominator. A clock gap alone leaves both intact.
    pub fn ratio(self) -> Option<(u64, u64)> {
        (!self.gaps.upload && !self.gaps.download && self.downloaded_bytes > 0)
            .then_some((self.uploaded_bytes, self.downloaded_bytes))
    }
}
