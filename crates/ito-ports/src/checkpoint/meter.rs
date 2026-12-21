//! The accuracy of the totals and the evidence that the last interval
//! ended are independent. No amount of picker verification can prove either.

use ito_domain::SharingStats;

/// A total and the evidence for its last interval. Only a flushed, drained
/// writer with no subsequent resume can supply exact totals at handoff.
/// Earlier gaps survive both variants.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MeterBaseline {
    /// The writer may have transferred more bytes after this sample.
    Open(SharingStats),
    /// The pause or shutdown fence still covers this exact last sample.
    Drained(SharingStats),
}

impl MeterBaseline {
    /// Totals and native readings, independent of whether transfer can resume.
    pub fn stats(&self) -> &SharingStats {
        match self {
            Self::Open(stats) | Self::Drained(stats) => stats,
        }
    }
}
