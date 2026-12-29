//! Reuse a single candidate set across owner turns. A later failure
//! must never erase a settled prefix or advance over an undecided piece.

use crate::store::StoreFailure;
use alloc::sync::Arc;
use core::time::Duration;

/// The worker owns the bitmap for this binding until sealing or cancellation.
/// A driver can share it for one call without copying it for every page.
#[derive(Clone, Debug)]
pub struct RecheckScan {
    /// One flag per piece in the installed layout, bounded by [super::MAX_PIECES].
    pub candidates: Arc<[bool]>,
    /// Resume at or after this index. A pending piece retains its index.
    pub start: u32,
    /// Yield after this much work, allowing one step even at zero.
    pub budget: Duration,
}

impl RecheckScan {
    /// Find the first candidate at or after `from`, or None at exhaustion.
    pub fn candidate(&self, from: u32) -> Option<u32> {
        let rest = self.candidates.get(usize::try_from(from).ok()?..)?;
        let distance = rest.iter().position(|&selected| selected)?;
        from.checked_add(u32::try_from(distance).ok()?)
    }
}

/// How to continue from [RecheckPage::next] after accounting for this page.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecheckStop {
    /// At least one candidate settled. Continue the scan or seal if exhausted.
    Turn,
    /// The next piece was submitted and needs another poll.
    Pending,
    /// Resolve this failure before retrying the next piece.
    Refused(StoreFailure),
}

/// Only candidates in the half-open range from the request's start to
/// `next` are settled. The replacement picker retains the verified bits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecheckPage {
    /// Resume position. A pending or refused candidate is at this index.
    pub next: u32,
    /// Logical bytes of missing whole candidates within this page alone.
    pub missing_bytes: u64,
    /// Outcome for work beyond the settled range.
    pub stop: RecheckStop,
}
