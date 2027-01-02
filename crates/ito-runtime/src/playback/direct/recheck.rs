//! Walk the chosen pieces exactly once, sharing the physical group and its
//! charged buffer with readers. A reader's cached result cannot stand in for a fresh audit.

use super::{
    Active, DriverResolver, PayloadRoot, Playback, PlaybackDriver, PlaybackGrant, PlaybackSource,
    PlaybackStore, StoreFailure, WorkerError,
};
use crate::{VerifiedBytes, playback::PlaybackInput};
use ito_domain::{FileId, Task};
use ito_ports::files::routing::Destination;

#[derive(Clone, Copy, Default)]
pub(super) struct Scan {
    from: u32,
    bytes: u64,
}

impl<S: PlaybackStore, F: PayloadRoot, R: DriverResolver<Driver: PlaybackDriver> + ?Sized>
    Playback<'_, S, F, R>
{
    pub(in crate::playback) fn checking_direct(&self) -> bool {
        matches!(&self.active, Some(Active::Direct { state, .. }) if state.scan.is_some())
    }

    /// Verify at most one fresh piece. Pass a selected file to acquire the
    /// group, including when every selected file is empty. Repeat until all
    /// wanted bytes are checked. A damaged piece withdraws completion under
    /// the original grant. Busy or exhausted media credit can retry here.
    /// Close the owner on cancellation or other failures. Keep it pinned
    /// through the final commit after the last successful turn.
    pub fn recheck_direct(
        &mut self,
        task: &Task,
        first: FileId,
    ) -> Result<VerifiedBytes, WorkerError> {
        if !matches!(self.input, PlaybackInput::Direct(_))
            || !task.recheck_requested()
            || task.execution().task != self.task
            || task.direct_playback() != Some(self.selection)
        {
            return Err(StoreFailure::StalePlan.into());
        }
        let wanted = task
            .progress()
            .ok_or(StoreFailure::StalePlan)?
            .wanted_bytes();
        if !self.checking_direct() {
            let permit = self.scheduler.ordinary(size_of::<PlaybackGrant>())?;
            let grant = self.grant(first)?;
            if grant.source != PlaybackSource::Direct(task.execution())
                || grant.control_version != task.control_version()
            {
                return Err(StoreFailure::StalePlan.into());
            }
            self.pin(grant, &permit)?;
        }
        let Some(Active::Direct { state, .. }) = self.active.as_mut() else {
            return Err(StoreFailure::StalePlan.into());
        };
        if state.grant.source != PlaybackSource::Direct(task.execution())
            || state.grant.control_version != task.control_version()
        {
            return Err(StoreFailure::StalePlan.into());
        }
        state.permit.check_open()?;
        let mut scan = *state.scan.get_or_insert_with(Scan::default);
        let mut next = state.routes.next_selected_piece(scan.from)?;
        if let Some(index) = next {
            // A damage receipt needs authority for a file on this very piece.
            let file = state
                .routes
                .piece(index)?
                .slices()
                .find_map(|slice| match slice.destination {
                    Destination::Payload(file) => Some(file),
                    Destination::Boundary | Destination::Padding => None,
                })
                .ok_or(StoreFailure::InvalidPlan)?;
            let grant = self
                .store
                .playback_grant(self.scope, self.task, self.selection, file)?;
            if grant.selection != self.selection
                || grant.file.manifest_id() != self.selection.manifest_id
                || grant.file.file_id() != file
            {
                return Err(StoreFailure::StalePlan.into());
            }
            state.check_source(grant)?;
            state.cached = None;
            state.verify(self.store, self.scope, grant, index, None)?;
            self.store.recheck_playback(self.scope, grant)?;
            scan.bytes = scan
                .bytes
                .checked_add(state.routes.piece(index)?.byte_count() as u64)
                .ok_or(StoreFailure::OutOfRange)?;
            scan.from = index.checked_add(1).ok_or(StoreFailure::OutOfRange)?;
            next = state.routes.next_selected_piece(scan.from)?;
        }
        if scan.bytes > wanted || next.is_none() != (scan.bytes == wanted) {
            return Err(StoreFailure::InvalidPlan.into());
        }
        if next.is_none() {
            state.check_pins()?;
            self.store.recheck_playback(self.scope, state.grant)?;
        }
        state.scan = Some(scan);
        Ok(VerifiedBytes {
            bytes: scan.bytes,
            wanted,
        })
    }

    /// Commit only after this owner has checked every piece for the
    /// original grant. Repeat on Busy while pinned. Close and reread the
    /// request on a lost reply, changed file or revoked authorization.
    pub fn finish_recheck(&self, task: &Task) -> Result<Task, StoreFailure> {
        use ito_ports::store::CommitPlan;
        let Some(Active::Direct { state, .. }) = self.active.as_ref() else {
            return Err(StoreFailure::StalePlan);
        };
        let grant = state.grant;
        if grant.source != PlaybackSource::Direct(task.execution())
            || grant.control_version != task.control_version()
            || task.direct_playback() != Some(grant.selection)
        {
            return Err(StoreFailure::StalePlan);
        }
        let scan = state.scan.ok_or(StoreFailure::InvalidPlan)?;
        if task
            .progress()
            .is_none_or(|progress| progress.wanted_bytes() != scan.bytes)
            || state.routes.next_selected_piece(scan.from)?.is_some()
        {
            return Err(StoreFailure::InvalidPlan);
        }
        let header = self
            .store
            .manifest_header(self.scope.history(), self.task)?;
        let _scratch = self
            .scheduler
            .ordinary(super::selection_bytes(header.width())?)?;
        let plan = CommitPlan::finish_recheck(task).map_err(|_| StoreFailure::StalePlan)?;
        let next = plan.next().clone();
        state.check_pins()?;
        self.store.finish_recheck(self.scope, grant, plan)?;
        Ok(next)
    }
}
