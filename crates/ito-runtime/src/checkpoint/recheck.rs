//! Process a single candidate per turn and yield to removal between turns.
//! Only the replacement session's picker can validate old bytes.

use super::progress::{Measurement, Turn};
use super::{
    Binding, CheckpointDriver, CheckpointStore, Checkpoints, DriverResolver, Permit, Selection,
    StoreFailure, WorkerError,
};
use crate::routing::resolve;
use ito_domain::{Generation, Revision, SelectionVersion};
use ito_engine::checkpoint::plan_recheck;
use ito_ports::checkpoint::{DriverFormat, Recheck};

pub(super) struct Cursor {
    binding: Binding,
    revision: Revision,
    selection: Selection,
    candidates: Vec<bool>,
    wanted_bytes: u64,
    missing_allowance: u64,
    format: DriverFormat,
    offset: usize,
    permit: Permit,
}

impl<S: CheckpointStore, R: DriverResolver<Driver: CheckpointDriver> + ?Sized>
    Checkpoints<'_, S, R>
{
    /// Pump one candidate. False means more work, true means the new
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
            let offset = {
                let _turn = permit.driver_turn(owner.session.instance)?;
                usize::try_from(driver.restart_cursor(self.history, binding, &selection)?)
                    .map_err(|_| StoreFailure::OutOfRange)?
            };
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
                candidates,
                format,
                offset,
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
        if let Some(index) = cursor
            .candidates
            .iter()
            .enumerate()
            .skip(cursor.offset)
            .find_map(|(index, verified)| verified.then_some(index))
        {
            let _turn = cursor.permit.driver_turn(owner.session.instance)?;
            let piece = u32::try_from(index).map_err(|_| StoreFailure::OutOfRange)?;
            let next = index.checked_add(1).ok_or(StoreFailure::OutOfRange)?;
            let bytes = cursor
                .selection
                .logical_bytes(piece)
                .map_err(|_| StoreFailure::OutOfRange)?;
            cursor.offset = index;
            let result = driver.restart_piece(self.history, binding, &cursor.selection, piece)?;
            let turn = match result {
                Recheck::Pending => return Ok(Turn::Waiting(piece)),
                Recheck::Verified => Turn::Checked(bytes),
                Recheck::Missing => Turn::Missing {
                    bytes,
                    allowance: cursor.missing_allowance,
                },
            };
            cursor.offset = next;
            return Ok(turn);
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
