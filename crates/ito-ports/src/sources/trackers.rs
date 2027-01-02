//! The receipt identifies the whole replacement, including non-trackers.
//! An explicit empty batch prevents falling back to the original sources.

use super::{MAX_SOURCES, SealedSources};
use core::fmt;

/// Exact count and authenticated ordered tag. Ciphertext is randomized
/// independently. Clearing the last entry has one canonical representation.
///
/// ```
/// use ito_ports::sources::TrackerBatch;
/// assert!(TrackerBatch::new(0, [1;32]).is_none());
/// ```
/// ```compile_fail
/// use ito_ports::sources::TrackerBatch;
/// let empty = TrackerBatch {count: 0,tag: [0;32]};
/// ```
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct TrackerBatch {
    count: u16,
    tag: [u8; 32],
}

impl TrackerBatch {
    /// Reject an oversized list or a noncanonical empty batch.
    pub fn new(count: u16, tag: [u8; 32]) -> Option<Self> {
        (usize::from(count) <= MAX_SOURCES && (count > 0 || tag == [0; 32]))
            .then_some(Self { count, tag })
    }

    /// Identity for a replacement supplied to the source store.
    pub fn of(batch: Option<&SealedSources>) -> Self {
        match batch {
            Some(list) => Self {
                // SealedSources admits at most MAX_SOURCES entries.
                count: list.entries().len() as u16,
                tag: *list.tag(),
            },
            None => Self {
                count: 0,
                tag: [0; 32],
            },
        }
    }

    /// Complete count, including all unchanged protocol roles.
    pub fn count(self) -> u16 {
        self.count
    }

    /// Authenticated equality only. Never print this tag.
    pub fn tag(&self) -> &[u8; 32] {
        &self.tag
    }
}

impl fmt::Debug for TrackerBatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrackerBatch")
            .field("count", &self.count)
            .finish_non_exhaustive()
    }
}
