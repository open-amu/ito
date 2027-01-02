//! Between pages, reread intent before using the original scan again.
//! Only the replacement session's picker can validate old bytes.

use super::progress::{Measurement, Turn};
use super::{
    Binding, CheckpointDriver, CheckpointStore, Checkpoints, DriverResolver, Permit, Selection,
    StoreFailure, WorkerError,
};
use crate::routing::resolve;
use ito_domain::{FileId, Generation, Revision, SelectionVersion};
use ito_engine::checkpoint::plan_recheck;
use ito_ports::checkpoint::{DriverFormat, RecheckPage, RecheckScan, RecheckStop};
use std::time::Duration;

// Give control and shutdown a turn between pages. A single file operation
// can outlast the budget, so this is not a deadline for the call itself.
const RECHECK_BUDGET: Duration = Duration::from_millis(10);

pub(super) struct Cursor {
    binding: Binding,
    revision: Revision,
    selection: Selection,
    scan: RecheckScan,
    ordinary: u32,
    priority: Option<FileId>,
    pending: bool,
    wanted_bytes: u64,
    missing_allowance: u64,
    format: DriverFormat,
    permit: Permit,
}

impl<S: CheckpointStore, R: DriverResolver<Driver: CheckpointDriver> + ?Sized>
    Checkpoints<'_, S, R>
{
    /// Check one page. False means more work, true means the new
    /// checkpoint is sealed. Drive the existing intent after sealing.
    /// Keep this worker on transient failure. On [WorkerError::MetainfoUnconfirmed]
    /// leave the writer paused for the user. The scan budget is released
    /// and [Self::recheck_progress] retains the reason for the block.
    /// A different binding needs a separate worker.
    /// Prioritize a selected file after polling any pending submission.
    /// This changes only the order of an already authorized candidate set.
    pub fn recheck(
        &mut self,
        binding: Binding,
        priority: Option<FileId>,
    ) -> Result<bool, WorkerError> {
        if self
            .cursor
            .as_ref()
            .is_some_and(|active| active.binding != binding)
        {
            return Err(StoreFailure::Busy.into());
        }
        let start = self.clock.elapsed();
        let turn = self.advance(binding, priority);
        // Other tasks need the scan budget while the user decides what
        // to do with a completed scan that found no matching pieces.
        if matches!(turn, Err(WorkerError::MetainfoUnconfirmed(_))) {
            self.cursor = None;
        }
        let measurement = self
            .measurement
            .get_or_insert_with(|| Measurement::new(binding, start));
        let wanted = self.cursor.as_ref().map_or(0, |cursor| cursor.wanted_bytes);
        measurement.record(binding, start, self.clock.elapsed(), wanted, turn)
    }

    fn advance(&mut self, binding: Binding, priority: Option<FileId>) -> Result<Turn, WorkerError> {
        let owner = binding.attempt.execution;
        let task = self.task(owner.task)?;
        if !task.rechecking() {
            self.cursor = None;
            return if owner.generation != Generation::FIRST
                && task.checkpoint_serial().is_some()
                && task
                    .confirmed_selection()
                    .is_some_and(|key| task.check_capture(binding, key, true).is_ok())
            {
                Ok(Turn::Complete)
            } else {
                Err(StoreFailure::StalePlan.into())
            };
        }
        if self.cursor.is_none() {
            let (permit, selection) = self.selection(&task, binding, true)?;
            let driver = resolve(self.drivers, owner.session)?;
            let format = driver.format().clone();
            // Only the original inherited choice can reuse a saved bitmap.
            // A refusal may have led to files outside that checkpoint.
            let mut candidates = if task.needs_full_recheck()
                || selection.selection_version() != SelectionVersion::INITIAL
            {
                ito_engine::checkpoint::plan_full_recheck(&selection)?
            } else {
                let status = self.store.metainfo_status(self.history, owner.task)?;
                let original = self.store.candidates(self.history, &task)?;
                plan_recheck(&original, &selection, &format, status)?
            };
            let position = {
                let _turn = permit.driver_turn(owner.session.instance)?;
                driver.restart_cursor(self.history, binding, &selection)?
            };
            let offset = usize::try_from(position.start).map_err(|_| StoreFailure::OutOfRange)?;
            if offset > candidates.len() {
                return Err(StoreFailure::StalePlan.into());
            }
            // Display only this worker's remaining candidates. The seal
            // covers the original scan, including pieces before the cursor.
            // A saved bitmap leaves no allowance for a missing candidate.
            let total = |flags: &[bool], start| {
                selection
                    .total(flags, start)
                    .map_err(|_| StoreFailure::OutOfRange)
            };
            let all = total(&candidates, 0)?;
            for (index, bit) in candidates.iter_mut().enumerate().skip(offset) {
                if position.prioritized(index as u32) {
                    *bit = false;
                }
            }
            let wanted_bytes = total(&candidates, offset)?;
            let start = position.pending.unwrap_or(position.start);
            if position.pending.is_some()
                && (start < position.start || candidates.get(start as usize) != Some(&true))
            {
                return Err(StoreFailure::InvalidPlan.into());
            }
            let verified = task.progress().map_or(0, |saved| saved.verified_bytes());
            let missing_allowance = all.checked_sub(verified).ok_or(StoreFailure::Corrupt)?;
            self.cursor = Some(Cursor {
                wanted_bytes,
                missing_allowance,
                binding,
                revision: task.revision(),
                selection,
                ordinary: position.start,
                priority: None,
                pending: position.pending.is_some(),
                scan: RecheckScan {
                    candidates: candidates.into(),
                    start,
                    priority: position.pending.map(|piece| piece + 1),
                    budget: RECHECK_BUDGET,
                },
                format,
                permit,
            });
        }
        let cursor = self.cursor.as_mut().ok_or(StoreFailure::StalePlan)?;
        if task.revision() != cursor.revision {
            self.cursor = None;
            return Err(StoreFailure::StalePlan.into());
        }
        let driver = resolve(self.drivers, owner.session)?;
        if driver.format() != &cursor.format {
            return Err(WorkerError::IncompatibleCheckpoint(owner.session));
        }
        if let Some(first) = cursor.next(priority)? {
            cursor.scan.start = first;
            let page = {
                let _turn = cursor.permit.driver_turn(owner.session.instance)?;
                driver.recheck(self.history, binding, &cursor.selection, &cursor.scan)?
            };
            return cursor.settle(page);
        }
        // No observation exists on the new execution yet. Reload only its
        // inherited accounting baseline, never credit the previous picker.
        let cursor = self.cursor.as_ref().ok_or(StoreFailure::StalePlan)?;
        let turn = cursor.permit.driver_turn(owner.session.instance)?;
        self.seal(
            driver,
            &task,
            binding,
            cursor.selection.clone(),
            None,
            super::Flush::Drained,
        )?;
        drop(turn);
        self.cursor = None;
        Ok(Turn::Complete)
    }
}

impl Cursor {
    fn next(&mut self, priority: Option<FileId>) -> Result<Option<u32>, WorkerError> {
        if self.pending {
            return Ok(Some(self.scan.start));
        }
        if self.priority != priority {
            self.priority = priority;
            self.scan.priority = None;
            if let Some(file) = priority
                && self.selection.files().contains(&file)
            {
                let span = self
                    .selection
                    .manifest()
                    .file(file)
                    .map_err(|_| StoreFailure::InvalidPlan)?;
                let piece = |n| u32::try_from(n).map_err(|_| StoreFailure::OutOfRange);
                let width = span.piece_length();
                self.scan.start = self.ordinary.max(piece(span.offset() / width)?);
                if span.length() != 0 {
                    self.scan.priority =
                        Some(piece((span.offset() + span.length()).div_ceil(width))?);
                }
            }
        }
        if self.scan.priority.is_some()
            && let Some(index) = self.scan.candidate(self.scan.start)
        {
            return Ok(Some(index));
        }
        self.scan.priority = None;
        Ok(self.scan.candidate(self.ordinary))
    }

    fn settle(&mut self, page: RecheckPage) -> Result<Turn, WorkerError> {
        let index = |n| usize::try_from(n).map_err(|_| StoreFailure::OutOfRange);
        let next = index(page.next)?;
        let candidates = &self.scan.candidates;
        let settled = candidates
            .get(index(self.scan.start)?..next)
            .ok_or(StoreFailure::OutOfRange)?;
        let valid = match page.stop {
            RecheckStop::Turn => !settled.is_empty(),
            RecheckStop::Pending | RecheckStop::Refused(_) => candidates.get(next) == Some(&true),
        };
        if !valid
            || self.scan.priority.is_some_and(|end| {
                page.next > end || (page.next == end && page.stop != RecheckStop::Turn)
            })
        {
            return Err(StoreFailure::InvalidPlan.into());
        }
        // A driver supplies a position, never the worker's byte count.
        // A gap in the bitmap adds nothing. Only the tail may be short.
        let checked_bytes = (self.scan.start..page.next)
            .zip(settled)
            .filter(|(_, marked)| **marked)
            .try_fold(0_u64, |sum, (piece, _)| {
                sum.checked_add(self.selection.logical_bytes(piece).ok()?)
            })
            .ok_or(StoreFailure::OutOfRange)?;
        let width = self.selection.manifest().piece_length();
        if page.missing_bytes > checked_bytes
            || (!page.missing_bytes.is_multiple_of(width)
                && page.missing_bytes % width != checked_bytes % width)
        {
            return Err(StoreFailure::InvalidPlan.into());
        }
        if self.scan.priority.is_some() {
            // A later worker gets the same evidence from restart_cursor.
            // Keep the ordinary prefix, dropping only this settled range.
            std::sync::Arc::make_mut(&mut self.scan.candidates)[index(self.scan.start)?..next]
                .fill(false);
        } else {
            self.ordinary = page.next;
        }
        self.pending = page.stop != RecheckStop::Turn;
        self.scan.start = page.next;
        Ok(Turn::Page {
            checked_bytes,
            allowance: self.missing_allowance,
            page,
        })
    }
}
