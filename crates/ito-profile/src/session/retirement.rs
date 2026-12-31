//! Keep the original registration until verified closure and an exclusive
//! drain. A failed transfer can need retirement even without slot pressure.

#[cfg(test)]
mod tests;

use super::*;

impl SessionWorker<'_> {
    pub(super) fn idle(&self, task: &Task) -> bool {
        // A completed picker can still owe the host an upload turn.
        let stopped = self.sharing == Some(ito_ports::sharing::SharingReply::Stopped);
        self.hold.idle(task, task.completion().filter(|_| stopped))
            && (task.completion().is_some_and(Completion::wanted_complete)
                || self.shared.playback.idle(self.task_id))
    }

    pub(super) fn yield_slot(&self, task: &Task, fresh: bool) -> bool {
        self.signal.waiting().is_some()
            && (self.idle(task) || (fresh && self.shared.playback.idle(self.task_id)))
            && !self
                .shared
                .demand
                .reader_pending(task, self.shared.demand.now())
            && self.root.identity().is_ok()
    }

    pub(super) fn claim(&self, advanced: bool) -> Result<bool, ProfileError> {
        let Some(waiter) = self.signal.waiting() else {
            return Ok(false);
        };
        Ok(waiter.current(self.shared)? && self.signal.begin_yield(waiter, advanced))
    }

    // A live partial picker cannot resume. Drain it and keep the full
    // choice queued, but leave edits available while the root is away.
    pub(super) fn retire_paused_scan(&mut self, task: &Task, binding: Option<Binding>) -> bool {
        if task.recheck_requested()
            || task.desired() != Desired::Paused
            || !task.rechecking()
            || task.confirmed_selection().is_none()
            || self.hold.local() == Local::Metainfo
        {
            return false;
        }
        if self.waiting_for_root() {
            self.hold_files(binding);
            return false;
        }
        true
    }

    // The previous priority request failed before any send. The live
    // writer still owns the support files. Check names only, then require
    // normal retirement and a full group audit on the new execution.
    pub(super) fn files_returned(
        &self,
        task: &Task,
        last: &mut Option<Instant>,
    ) -> Result<bool, ProfileError> {
        use ito_ports::files::PayloadRoot;
        if task.desired() != Desired::Run
            || task.is_frozen()
            || task.selection().is_some()
            || task.latest_selection().is_none()
            || !self.hold.files()
            || self.hold.full()
            || last.is_some_and(|at| at.elapsed() < Duration::from_secs(1))
        {
            return Ok(false);
        }
        *last = Some(Instant::now());
        let store = &*self.shared.store;
        let found = (|| {
            let (base, members) = store.displaced_files(store.history(), task)?;
            let paths = self.root.locate(&base, &members)?;
            Ok(!members.is_empty()
                && paths.len() == members.len()
                && paths.iter().all(Option::is_some))
        })();
        match found {
            Err(ProfileError::Storage(
                StoreFailure::StalePlan
                | StoreFailure::Unauthorized
                | StoreFailure::Unavailable
                | StoreFailure::Busy,
            )) => Ok(false),
            result => result,
        }
    }

    pub(super) fn can_retire(&self, task: &Task, work: &[DriveAction], pending: bool) -> bool {
        task.desired() != Desired::Removed
            && !task.is_frozen()
            // A requested selection can outlive this session. A send
            // grant or unresolved inspection must settle here first.
            && !pending && self.inspection.is_none()
            && (!work.contains(&DriveAction::Control)
                || (self.hold.files() && task.confirmed_selection().is_some()))
    }

    pub(super) fn retire(mut self, task: &Task) -> Result<(), ProfileError> {
        let shared = self.shared;
        if task.completion().is_some_and(Completion::wanted_complete)
            && task.desired() == Desired::Run
            && self.signal.retiring()
        {
            shared.playback.handoff(self.task_id);
        }
        registration::drain(shared, self.task_id)?;
        self.waiter = None;
        let next = ito_runtime::registration_session(
            shared.store.history(),
            task,
            Some(self.driver.session().epoch),
        )?;
        let mut worker = Retirements::from_checkpoints(self.checkpoints);
        #[cfg(test)]
        tests::before_retire(shared, self.task_id);
        let mut delay = Duration::from_millis(10);
        loop {
            if shared.abandoned.load(Ordering::Acquire) {
                return Ok(());
            }
            match worker.retire(self.task_id, next, self.root) {
                Ok(_) => break,
                Err(WorkerError::Storage(
                    StoreFailure::Busy | StoreFailure::StalePlan | StoreFailure::OutcomeUnknown,
                )) => {
                    let current = reread(shared, || shared.task(self.task_id))?;
                    if current.execution().session == next {
                        break;
                    }
                }
                Err(error) => return Err(error.into()),
            }
            worker.wait_to_retry(delay)?;
            delay = delay.saturating_mul(2).min(Duration::from_secs(1));
        }
        // Busy and lost replies count only once, after the successor is
        // durable. The coordinator cannot admit it before joining us.
        if self.transfer == Transfer::Damaged
            || worker.damaged_at_close(task.execution())
            || self.driver.unreadable_at_close(task.execution())
        {
            let successor = reread(shared, || shared.task(self.task_id))?;
            if successor.execution().session == next
                && successor.control_version() == task.control_version()
            {
                shared.parking.damaged(&successor, Instant::now());
            }
        }
        Ok(())
    }
}
