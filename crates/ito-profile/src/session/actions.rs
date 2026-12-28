//! Re-evaluate the durable snapshot between calls. A retry is an
//! inspection whenever the original action may have reached the driver.

use super::*;
use ito_domain::{ControlEffect, SelectionStatus, SharingPolicy};
use ito_runtime::{Controls, Delivery, Periodic, RecheckState, Recovery};
use std::num::NonZeroU16;

impl SessionWorker<'_> {
    pub(super) fn work(
        &self,
        task: &Task,
        binding: Option<Binding>,
        pending: bool,
    ) -> Result<Vec<DriveAction>, ProfileError> {
        use DriveAction::*;
        let Some(binding) = binding else {
            return Ok(match task.creation() {
                Creation::Ready if task.desired() == Desired::Run => vec![Dispatch],
                Creation::Rejected(..) => return Err(DriverError::Invalid.into()),
                Creation::Quarantined { .. } => return Err(StoreFailure::UnmatchedBinding.into()),
                Creation::Ready
                | Creation::Superseded
                | Creation::Bound(..)
                | Creation::Dispatching(_)
                | Creation::Uncertain(_) => vec![Recover],
            });
        };
        let mut ready = Vec::with_capacity(6);
        if self.network.changed(self.shared, task)? {
            ready.push(Restrict);
        }
        let action = task.binding_action(binding);
        if pending
            || self.inspection.is_some()
            || matches!(
                action,
                Some(ControlEffect::Pause | ControlEffect::Stop | ControlEffect::Resume)
            )
        {
            ready.push(Control);
        } else if matches!(action, Some(ControlEffect::Select(_))) && self.checked {
            ready.push(Select);
        }
        if task.desired() == Desired::Removed {
            return Ok(ready);
        }
        ready.push(Observe);
        if matches!(task.selection(), Some(SelectionStatus::Confirmed(_)))
            && action.is_none()
            && !pending
            && self.inspection.is_none()
        {
            if task.rechecking() {
                if self.blocker != Some(TaskBlocker::MetainfoUnconfirmed) {
                    ready.push(Recheck);
                }
            } else {
                ready.push(Checkpoint);
                if task.checkpoint_serial().is_some()
                    && task.desired() == Desired::Run
                    && self.blocker != Some(TaskBlocker::Files)
                {
                    ready.push(Sharing);
                }
            }
        }
        if self.network.confirmed(self.shared)? && !ready.contains(&Restrict) {
            ready.push(Network);
        }
        Ok(ready)
    }

    pub(super) fn act(
        &mut self,
        action: DriveAction,
        task: &Task,
        binding: Option<Binding>,
    ) -> Result<DriveOutcome, ProfileError> {
        let shared = self.shared;
        let store = &*shared.store;
        let history = store.history();
        let controls = Controls::new(store, history, &**self.driver, &shared.scheduler);
        let writer = || binding.ok_or(StoreFailure::UnmatchedBinding);
        match action {
            DriveAction::Dispatch => {
                let driver = &**self.driver;
                #[cfg(all(test, unix))]
                let driver = &crate::fixture::Dispatch(driver, shared);
                Delivery::new(store, history, driver, &shared.scheduler)
                    .dispatch_files(self.task_id, self.root)?;
                Ok(DriveOutcome::Done)
            }
            DriveAction::Control => {
                if task.desired() == Desired::Removed {
                    shared.announcers.stop(self.task_id)?;
                    shared.playback.stop(self.task_id)?;
                    self.waiter = None;
                }
                if let Some(action) = self.inspection {
                    let result = controls.retry_inspection(action)?;
                    self.inspection = None;
                    return Ok(result.into());
                }
                Ok(controls.drive(writer()?)?.into())
            }
            DriveAction::Select => {
                #[cfg(test)]
                {
                    let before = shared.before_selection.lock().expect("selection").take();
                    if let Some(before) = before {
                        before();
                    }
                }
                self.completion = None;
                Ok(controls.drive_selection(writer()?, self.root)?.into())
            }
            DriveAction::Observe => {
                let binding = writer()?;
                if self.waiter.is_none() {
                    self.waiter = Some(self.driver.transfer_waiter(binding)?);
                }
                let observed = self.driver.pump(binding)?;
                self.checked = observed.checked;
                self.transfer = Transfer::observed(&observed);
                shared.playback.notify(self.task_id);
                Ok(DriveOutcome::Done)
            }
            DriveAction::Checkpoint => self.capture(task, writer()?),
            DriveAction::Recheck => {
                if self.checkpoints.recheck(writer()?)? {
                    self.blocker = None;
                    Ok(DriveOutcome::Done)
                } else if self
                    .checkpoints
                    .recheck_progress()
                    .is_some_and(|p| matches!(p.phase, RecheckState::Advancing))
                {
                    Ok(DriveOutcome::More)
                } else {
                    Ok(DriveOutcome::After(Duration::from_millis(10)))
                }
            }
            DriveAction::Sharing => {
                let binding = writer()?;
                if self.checkpoints.sharing_policy(binding)? != SharingPolicy::Disabled {
                    self.checkpoints.drive_sharing(binding)?;
                }
                self.completion = Some(self.checkpoints.completion(binding)?);
                Ok(DriveOutcome::After(Duration::from_secs(1)))
            }
            DriveAction::Network | DriveAction::Restrict => {
                self.network_turn(task, writer()?, action)
            }
            DriveAction::Recover => {
                if task.desired() == Desired::Removed {
                    if shared.files(self.root).release(self.task_id)? {
                        return Ok(DriveOutcome::Done);
                    }
                    // A retired binding has no further controls to recover.
                    if matches!(task.creation(), Creation::Bound(..)) {
                        return Ok(DriveOutcome::Retry);
                    }
                }
                let after = self.task_id.get().checked_sub(1).and_then(TaskId::new);
                let mut outcome = DriveOutcome::Retry;
                let page = Recovery::new(store, history, &**self.driver, &shared.scheduler)
                    .recover_page_with_progress(after, NonZeroU16::MIN, |_, progress| {
                        outcome = progress.into()
                    })?;
                for row in page {
                    if row.task != self.task_id {
                        return Err(StoreFailure::StalePlan.into());
                    }
                    if let Err(errors) = row.state {
                        return self.recovery_errors(errors);
                    }
                }
                Ok(outcome)
            }
        }
    }

    pub(super) fn files_available(&mut self) {
        if self.blocker == Some(TaskBlocker::Files) {
            self.blocker = None;
            self.network.invalidate();
        }
    }

    fn capture(&mut self, task: &Task, binding: Binding) -> Result<DriveOutcome, ProfileError> {
        if task.desired() == Desired::Paused {
            self.checkpoints.capture(binding)?;
            self.files_available();
            return Ok(DriveOutcome::After(Duration::from_secs(30)));
        }
        let delay = match self.checkpoints.periodic(binding)? {
            Periodic::Captured(_) => {
                self.files_available();
                Duration::from_secs(30)
            }
            Periodic::Deferred(after) => after,
        };
        Ok(DriveOutcome::After(delay))
    }
}
