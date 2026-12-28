//! Keep the original registration until verified closure and an exclusive
//! drain. A failed transfer can need retirement even without slot pressure.

use super::*;

impl SessionWorker<'_> {
    pub(super) fn yield_slot(&self, task: &Task) -> bool {
        let reports = &self.shared.reports;
        self.signal.requested()
            && self.shared.playback.idle(self.task_id)
            && reports.can_yield_current(task, self.blocker, self.completion, Instant::now())
            && self.root.identity().is_ok()
    }

    pub(super) fn can_retire(&self, task: &Task, work: &[DriveAction], pending: bool) -> bool {
        task.desired() != Desired::Removed
            && !task.is_frozen()
            // A requested selection can outlive this session. A send
            // grant or unresolved inspection must settle here first.
            && !pending && self.inspection.is_none()
            && (!work.contains(&DriveAction::Control)
                || self.transfer == Transfer::Interrupted
                || (self.blocker == Some(TaskBlocker::Files) && task.confirmed_selection().is_some()))
    }

    pub(super) fn retire(mut self, task: &Task) -> Result<(), ProfileError> {
        let shared = self.shared;
        registration::drain(shared, self.task_id)?;
        self.waiter = None;
        let history = shared.store.history();
        let next =
            ito_runtime::registration_session(history, task, Some(self.driver.session().epoch))?;
        // Return the interrupted scan's reservation before the final flush.
        drop(self.checkpoints);
        let mut worker = Retirements::new(
            &*shared.store,
            history,
            &**self.driver,
            &shared.scheduler,
            &shared.clock,
        );
        let mut delay = Duration::from_millis(10);
        while !shared.abandoned.load(Ordering::Acquire) {
            match worker.retire(self.task_id, next, self.root) {
                Ok(_) => return Ok(()),
                Err(WorkerError::Storage(
                    StoreFailure::Busy | StoreFailure::StalePlan | StoreFailure::OutcomeUnknown,
                )) => {
                    let current = reread(shared, || shared.task(self.task_id))?;
                    if current.execution().session == next {
                        return Ok(());
                    }
                }
                Err(error) => return Err(error.into()),
            }
            std::thread::park_timeout(delay);
            delay = delay.saturating_mul(2).min(Duration::from_secs(1));
        }
        Ok(())
    }
}
