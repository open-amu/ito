//! Between pages, reread intent before using the original scan again.
//! Only the replacement session's picker can validate old bytes.

use super::progress::{Measurement, Turn};
use super::{
    Binding, CheckpointDriver, CheckpointStore, Checkpoints, DriverResolver, Permit, Selection,
    StoreFailure, WorkerError,
};
use crate::routing::resolve;
use ito_domain::{Generation, Revision, SelectionVersion};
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
    pub fn recheck(&mut self, binding: Binding) -> Result<bool, WorkerError> {
        if self
            .cursor
            .as_ref()
            .is_some_and(|active| active.binding != binding)
        {
            return Err(StoreFailure::Busy.into());
        }
        let start = self.clock.elapsed();
        let turn = self.advance(binding);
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

    fn advance(&mut self, binding: Binding) -> Result<Turn, WorkerError> {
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
            let candidates = if task.needs_full_recheck()
                || selection.selection_version() != SelectionVersion::INITIAL
            {
                ito_engine::checkpoint::plan_full_recheck(&selection)?
            } else {
                let status = self.store.metainfo_status(self.history, owner.task)?;
                let original = self.store.candidates(self.history, &task)?;
                plan_recheck(&original, &selection, &format, status)?
            };
            let start = {
                let _turn = permit.driver_turn(owner.session.instance)?;
                driver.restart_cursor(self.history, binding, &selection)?
            };
            let offset = usize::try_from(start).map_err(|_| StoreFailure::OutOfRange)?;
            if offset > candidates.len() {
                return Err(StoreFailure::StalePlan.into());
            }
            // Display only this worker's remaining candidates. The seal
            // covers the original scan, including pieces before the cursor.
            // A saved bitmap leaves no allowance for a missing candidate.
            let total = |start| {
                selection
                    .total(&candidates, start)
                    .map_err(|_| StoreFailure::OutOfRange)
            };
            let all = total(0)?;
            let wanted_bytes = if offset == 0 { all } else { total(offset)? };
            let verified = task.progress().map_or(0, |saved| saved.verified_bytes());
            let missing_allowance = all.checked_sub(verified).ok_or(StoreFailure::Corrupt)?;
            self.cursor = Some(Cursor {
                wanted_bytes,
                missing_allowance,
                binding,
                revision: task.revision(),
                selection,
                scan: RecheckScan {
                    candidates: candidates.into(),
                    start,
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
        if let Some(first) = cursor.scan.candidate(cursor.scan.start) {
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
        if !valid {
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
        self.scan.start = page.next;
        Ok(Turn::Page {
            checked_bytes,
            allowance: self.missing_allowance,
            page,
        })
    }
}
