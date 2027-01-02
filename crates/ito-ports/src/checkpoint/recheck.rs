//! Reuse a single candidate set across owner turns. A later failure
//! must never erase a settled prefix or advance over an undecided piece.

use crate::store::StoreFailure;
use alloc::{sync::Arc, vec::Vec};
use core::time::Duration;

/// A priority page cannot advance the ordinary scan over unexamined
/// pieces. Remember its settled candidates at one bit per piece.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecheckCursor {
    /// First ordinary candidate not settled, including a pending one.
    pub start: u32,
    /// A pending submission must settle before changing the page order.
    pub pending: Option<u32>,
    priority: Vec<u64>,
}

impl From<u32> for RecheckCursor {
    fn from(start: u32) -> Self {
        Self {
            start,
            ..Self::default()
        }
    }
}

impl RecheckCursor {
    /// True only for settled priority submissions, including rejected ones.
    pub fn prioritized(&self, index: u32) -> bool {
        self.priority
            .get(index as usize / 64)
            .is_some_and(|word| word & (1 << (index % 64)) != 0)
    }

    /// Record an audited run outside the ordinary prefix. The caller checks
    /// membership against the installed layout before submitting the run.
    pub fn settle_priority(&mut self, run: core::ops::Range<u32>) -> Result<(), StoreFailure> {
        let end = usize::try_from(run.end).map_err(|_| StoreFailure::OutOfRange)?;
        if run.is_empty() || end > super::MAX_PIECES {
            return Err(StoreFailure::OutOfRange);
        }
        self.priority
            .resize(self.priority.len().max(end.div_ceil(64)), 0);
        for index in run {
            self.priority[index as usize / 64] |= 1 << (index % 64);
        }
        Ok(())
    }
}

/// The worker owns the bitmap for this binding until sealing or cancellation.
/// A driver can share it for one call without copying it for every page.
#[derive(Clone, Debug)]
pub struct RecheckScan {
    /// One flag per piece in the installed layout, bounded by [super::MAX_PIECES].
    pub candidates: Arc<[bool]>,
    /// Resume at or after this index. A pending piece retains its index.
    pub start: u32,
    /// Exclusive end of a priority page. Never include a later file's
    /// candidate in the same page. None continues the ordinary scan.
    pub priority: Option<u32>,
    /// Yield after this much work, allowing one step even at zero.
    pub budget: Duration,
}

impl RecheckScan {
    /// Find the first candidate at or after `from`, or None at exhaustion.
    pub fn candidate(&self, from: u32) -> Option<u32> {
        let end = self
            .priority
            .map_or(self.candidates.len(), |end| end as usize);
        let rest = self.candidates.get(usize::try_from(from).ok()?..end)?;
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
