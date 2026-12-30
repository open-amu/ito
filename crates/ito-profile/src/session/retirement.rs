//! Keep the original registration until verified closure and an exclusive
//! drain. A failed transfer can need retirement even without slot pressure.

#[cfg(windows)]
mod windows;

use super::*;

impl SessionWorker<'_> {
    pub(super) fn idle(&self, task: &Task) -> bool {
        // A completed picker can still owe the host an upload turn.
        let stopped = self.sharing == Some(ito_ports::sharing::SharingReply::Stopped);
        self.hold.idle(task, task.completion().filter(|_| stopped))
    }

    pub(super) fn yield_slot(&self, task: &Task) -> bool {
        self.signal.requested()
            && self.shared.playback.idle(self.task_id)
            && self.signal.current(task)
            && self.idle(task)
            && !self
                .shared
                .demand
                .reader_pending(task, self.shared.demand.now())
            && self.root.identity().is_ok()
    }

    // A live partial picker cannot resume. Drain it and keep the full
    // choice queued, but leave edits available while the root is away.
    pub(super) fn retire_paused_scan(&mut self, task: &Task, binding: Option<Binding>) -> bool {
        if task.desired() != Desired::Paused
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
        registration::drain(shared, self.task_id)?;
        self.waiter = None;
        let next = ito_runtime::registration_session(
            shared.store.history(),
            task,
            Some(self.driver.session().epoch),
        )?;
        let mut worker = Retirements::from_checkpoints(self.checkpoints);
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
            let pause = delay;
            #[cfg(windows)]
            let pause = if shared.closing.load(Ordering::Acquire) {
                windows::close_delay(self.task_id, delay)
            } else {
                pause
            };
            std::thread::park_timeout(pause);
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
