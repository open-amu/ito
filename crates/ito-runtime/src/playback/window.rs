//! Only fully covered, correlated replies may fill a cut. The output stays
//! private until every cut is present and the host rechecks the grant.

#[cfg(test)]
mod tests;

use super::{RangeStatus, ReadTicket};
use ito_domain::{ByteRange, PieceMap, PieceSlice};
use ito_ports::store::StoreFailure;
use std::time::Instant;

pub(super) struct Window {
    pub ticket: ReadTicket,
    pub deadline: Instant,
    plan: PieceMap,
    contents: Contents,
}

// Terminal results retain only a diagnostic. The reader keeps its lease
// and may seek again without holding any old delivery bytes.
enum Contents {
    Active {
        received: Vec<bool>,
        data: Box<[u8]>,
    },
    TimedOut(ByteRange),
    Failed(StoreFailure),
}

// An unavailable native reply affects only this poll. Evidence of damaged
// bytes invalidates all windows that might still expose the piece.
#[derive(Clone, Copy)]
pub(super) enum Invalidation {
    Lost(ReadTicket, u32),
    Damaged(u32),
}

impl Window {
    pub(super) fn new(ticket: ReadTicket, deadline: Instant, plan: PieceMap, size: usize) -> Self {
        Self {
            ticket,
            deadline,
            contents: Contents::Active {
                received: plan.slices().map(|_| false).collect(),
                data: vec![0; size].into_boxed_slice(),
            },
            plan,
        }
    }

    pub(super) fn started(&self) -> bool {
        matches!(&self.contents, Contents::Active { received, .. } if received.iter().any(|&present| present))
    }

    pub(super) fn ready(&self) -> bool {
        matches!(&self.contents, Contents::Active { received, .. } if received.iter().all(|&present| present))
    }

    pub(super) fn missing(&self) -> impl Iterator<Item = PieceSlice> + '_ {
        let received: &[bool] = match &self.contents {
            Contents::Active { received, .. } => received,
            Contents::TimedOut(_) | Contents::Failed(_) => &[],
        };
        self.plan
            .slices()
            .zip(received)
            .filter_map(|(cut, &present)| (!present).then_some(cut))
    }

    pub(super) fn wants(&self, index: u32) -> bool {
        let Contents::Active { received, .. } = &self.contents else {
            return false;
        };
        let first = self.plan.piece_indices().start;
        u64::from(index)
            .checked_sub(first)
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|n| received.get(n))
            == Some(&false)
    }

    pub(super) fn expire(&mut self, now: Instant) -> bool {
        if now >= self.deadline {
            let gap = self.missing().next().map(|cut| cut.file_range());
            if let Some(gap) = gap {
                self.contents = Contents::TimedOut(gap);
                return true;
            }
        }
        false
    }

    pub(super) fn accept(
        &mut self,
        index: u32,
        range: Option<ByteRange>,
        bytes: &[u8],
    ) -> Result<(), StoreFailure> {
        if !self.wants(index) {
            return Ok(());
        }
        let (slot, cut) = self
            .plan
            .slices()
            .enumerate()
            .find(|(_, cut)| cut.piece_index() == u64::from(index))
            .ok_or(StoreFailure::InvalidPlan)?;
        let (base, limit) = range.map_or((0, cut.piece_length()), |r| (r.start(), r.end()));
        if limit > cut.piece_length() || usize::try_from(limit - base) != Ok(bytes.len()) {
            return Err(StoreFailure::UnmatchedReply);
        }
        let src = cut.piece_range();
        if src.start() < base || src.end() > limit {
            // A sibling requested another slice of the same large piece.
            return Ok(());
        }
        let from = usize::try_from(src.start() - base).map_err(|_| StoreFailure::OutOfRange)?;
        let to = usize::try_from(src.end() - base).map_err(|_| StoreFailure::OutOfRange)?;
        let offset = cut.file_range().start() - self.plan.file_range().start();
        let start = usize::try_from(offset).map_err(|_| StoreFailure::OutOfRange)?;
        let end = start
            .checked_add(to - from)
            .ok_or(StoreFailure::OutOfRange)?;
        let Contents::Active { received, data } = &mut self.contents else {
            return Err(StoreFailure::InvalidPlan);
        };
        let destination = data.get_mut(start..end).ok_or(StoreFailure::InvalidPlan)?;
        destination.copy_from_slice(bytes.get(from..to).ok_or(StoreFailure::UnmatchedReply)?);
        received[slot] = true;
        Ok(())
    }

    pub(super) fn invalidate(&mut self, reason: Invalidation) -> bool {
        let cause = match reason {
            Invalidation::Lost(ticket, index) => {
                if ticket != self.ticket || !self.wants(index) {
                    return false;
                }
                StoreFailure::Unavailable
            }
            Invalidation::Damaged(piece_index) => {
                if !self.plan.piece_indices().contains(&u64::from(piece_index))
                    || !matches!(
                        self.contents,
                        Contents::Active { .. } | Contents::Failed(StoreFailure::Unavailable)
                    )
                {
                    return false;
                }
                StoreFailure::PieceRecheckRequired { piece_index }
            }
        };
        self.contents = Contents::Failed(cause);
        true
    }

    pub(super) fn into_ready(self) -> Result<Box<[u8]>, StoreFailure> {
        match self.contents {
            Contents::Active { received, data } if received.iter().all(|&part| part) => Ok(data),
            Contents::Active { .. } | Contents::Failed(_) | Contents::TimedOut(_) => {
                Err(StoreFailure::StalePlan)
            }
        }
    }

    // Take a failure only on the affected caller's poll. Other tickets
    // can encounter this reply while servicing the same batch.
    pub(super) fn report(slot: &mut Option<Self>) -> Result<RangeStatus<'_>, StoreFailure> {
        if let Some(cut) = slot.as_ref().and_then(|window| window.missing().next()) {
            return Ok(RangeStatus::Waiting(cut.file_range()));
        }
        match slot {
            None => Err(StoreFailure::StalePlan),
            Some(Self {
                contents: Contents::Failed(cause),
                ..
            }) => {
                let cause = *cause;
                *slot = None;
                Err(cause)
            }
            Some(Self {
                contents: Contents::TimedOut(gap),
                ..
            }) => Ok(RangeStatus::TimedOut(*gap)),
            Some(Self {
                contents: Contents::Active { data, .. },
                ..
            }) => Ok(RangeStatus::Ready(data)),
        }
    }
}
