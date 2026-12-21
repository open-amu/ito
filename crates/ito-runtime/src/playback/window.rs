//! Only whole, correlated piece replies may fill a cut. The output stays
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
    received: Vec<bool>,
    data: Box<[u8]>,
    timeout: Option<ByteRange>,
}

impl Window {
    pub(super) fn new(ticket: ReadTicket, deadline: Instant, plan: PieceMap, size: usize) -> Self {
        Self {
            ticket,
            deadline,
            received: plan.slices().map(|_| false).collect(),
            plan,
            data: vec![0; size].into_boxed_slice(),
            timeout: None,
        }
    }

    pub(super) fn missing(&self) -> impl Iterator<Item = PieceSlice> + '_ {
        self.plan
            .slices()
            .zip(&self.received)
            .filter_map(|(cut, &present)| (!present && self.timeout.is_none()).then_some(cut))
    }

    pub(super) fn wants(&self, index: u32) -> bool {
        let first = self.plan.piece_indices().start;
        self.timeout.is_none()
            && u64::from(index)
                .checked_sub(first)
                .and_then(|n| usize::try_from(n).ok())
                .and_then(|n| self.received.get(n))
                == Some(&false)
    }

    pub(super) fn expire(&mut self, now: Instant) -> bool {
        if now >= self.deadline && self.timeout.is_none() {
            let gap = self.missing().next().map(|cut| cut.file_range());
            if let Some(gap) = gap {
                self.timeout = Some(gap);
                self.data = Box::default();
                return true;
            }
        }
        false
    }

    pub(super) fn accept(&mut self, index: u32, bytes: &[u8]) -> Result<(), StoreFailure> {
        if !self.wants(index) {
            return Ok(());
        }
        let (slot, cut) = self
            .plan
            .slices()
            .enumerate()
            .find(|(_, cut)| cut.piece_index() == u64::from(index))
            .ok_or(StoreFailure::InvalidPlan)?;
        if usize::try_from(cut.piece_length()) != Ok(bytes.len()) {
            return Err(StoreFailure::UnmatchedReply);
        }
        let src = cut.piece_range();
        let from = usize::try_from(src.start()).map_err(|_| StoreFailure::OutOfRange)?;
        let to = usize::try_from(src.end()).map_err(|_| StoreFailure::OutOfRange)?;
        let offset = cut.file_range().start() - self.plan.file_range().start();
        let start = usize::try_from(offset).map_err(|_| StoreFailure::OutOfRange)?;
        let end = start
            .checked_add(to - from)
            .ok_or(StoreFailure::OutOfRange)?;
        let destination = self
            .data
            .get_mut(start..end)
            .ok_or(StoreFailure::InvalidPlan)?;
        destination.copy_from_slice(bytes.get(from..to).ok_or(StoreFailure::UnmatchedReply)?);
        self.received[slot] = true;
        Ok(())
    }

    pub(super) fn status(&self) -> RangeStatus<'_> {
        if let Some(gap) = self.timeout {
            RangeStatus::TimedOut(gap)
        } else if let Some(cut) = self.missing().next() {
            RangeStatus::Waiting(cut.file_range())
        } else {
            RangeStatus::Ready(&self.data)
        }
    }
}
