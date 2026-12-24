//! Bound small, scattered write batches on Darwin without forcing a
//! hot working set out to disk on every pass.

use super::{Member, Result, StoreFailure};
use std::io;

#[cfg(test)]
mod tests;

// Small scattered writes trade a shorter batch for lower tail latency.
// Neither minimum bounds the bytes flushed. Even a sequential
// stream eventually crosses the span threshold. Preserve coalescing on
// short files and repeated writes confined to the same 128 MiB.
const SMALL: usize = 16 << 10;
const BATCH: u8 = 4;
const LOCAL: u64 = 128 << 20;

// This is a scheduling estimate, never a record of coverage or durability.
// Each selected pin owns its window. No file, buffer or deferred work is
// retained when the pin closes or the selection changes.
pub(super) struct Writeback(State);

enum State {
    Disabled,
    Clean,
    Pending {
        low: u64,
        high: u64,
        count: u8,
        largest: usize,
    },
}

impl Writeback {
    pub(super) fn new(member: Member) -> Self {
        Self(match member {
            Member::Base(_) => State::Disabled,
            Member::Payload(_) => State::Clean,
        })
    }

    pub(super) fn synced(&mut self) {
        match self.0 {
            State::Disabled | State::Clean => {}
            State::Pending { .. } => self.0 = State::Clean,
        }
    }

    pub(super) fn written(
        &mut self,
        offset: u64,
        length: usize,
        request: impl FnOnce() -> io::Result<()>,
    ) -> Result<()> {
        let (low, high, count, largest) = match self.0 {
            State::Disabled => return Ok(()),
            State::Clean => (offset, offset, 0, length),
            State::Pending {
                low,
                high,
                count,
                largest,
            } => (
                low.min(offset),
                high.max(offset),
                count,
                largest.max(length),
            ),
        };
        // A local working set can saturate the counter without pushing.
        let count = count.saturating_add(1);
        let minimum = if largest <= SMALL { 3 } else { BATCH };
        if count < minimum || high - low < LOCAL {
            self.0 = State::Pending {
                low,
                high,
                count,
                largest,
            };
            return Ok(());
        }

        // A push is advisory. Never retry an uncertain write or use the
        // request as a substitute for the explicit sync and ownership audit.
        match request() {
            Ok(()) => self.0 = State::Clean,
            Err(error) if error.kind() == io::ErrorKind::Unsupported => self.0 = State::Disabled,
            Err(_) => return Err(StoreFailure::OutcomeUnknown),
        }
        Ok(())
    }
}
