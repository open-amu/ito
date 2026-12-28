//! Re-evaluate the durable snapshot between calls. A retry is an
//! inspection whenever the original action may have reached the driver.

#[cfg(test)]
mod tests;

use super::*;
use ito_domain::SharingPolicy;
use ito_ports::control::Progress;
use ito_runtime::{Controls, Delivery, Periodic, RecheckState, Recovery};
use std::num::NonZeroU16;

impl SessionWorker<'_> {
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
                let progress = controls.drive(writer()?)?;
                Ok(self.control_progress(task, binding, progress))
            }
            DriveAction::Select => {
                #[cfg(test)]
                {
                    let before = shared.before_selection.lock().expect("selection").take();
                    if let Some(before) = before {
                        before();
                    }
                }
                self.sharing = None;
                self.flow = None;
                let progress = controls.drive_selection(writer()?, self.root)?;
                self.files_available();
                Ok(self.control_progress(task, binding, progress))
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
                    self.hold.set(Local::Clear);
                    Ok(DriveOutcome::Done)
                } else {
                    let progress = self
                        .checkpoints
                        .recheck_progress()
                        .ok_or(StoreFailure::InvalidPlan)?;
                    unfinished_recheck(progress.phase)
                }
            }
            DriveAction::Sharing => {
                let binding = writer()?;
                self.sharing = Some(
                    if self.checkpoints.sharing_policy(binding)? == SharingPolicy::Disabled {
                        ito_ports::sharing::SharingReply::Stopped
                    } else {
                        self.checkpoints.drive_sharing(binding)?
                    },
                );
                let sample = self.checkpoints.record_completion(binding)?;
                let peers = self
                    .driver
                    .swarm(binding)
                    .ok()
                    .map(|swarm| swarm.encrypted_peers.saturating_add(swarm.plaintext_peers));
                self.flow = Some(Flow::next(self.flow, Instant::now(), sample, peers));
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

    fn control_progress(
        &mut self,
        task: &Task,
        binding: Option<Binding>,
        progress: Progress,
    ) -> DriveOutcome {
        // A granted choice can wait for its original pins. Check after
        // delivery or inspection so an outage never blocks a readback.
        if progress == Progress::Uncertain
            && matches!(task.selection(), Some(SelectionStatus::Pending(_)))
            && self.waiting_for_root()
        {
            self.hold_files(binding);
        }
        progress.into()
    }

    fn files_available(&mut self) {
        if self.hold.files() {
            self.hold.set(Local::Clear);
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
            Periodic::Deferred(after) => {
                // The cooldown says nothing about file identity. Check
                // only a blocked writer without advancing its checkpoint.
                if self.hold.files() {
                    self.driver.check_transfer_files(task)?;
                    self.files_available();
                }
                after
            }
        };
        Ok(DriveOutcome::After(delay))
    }
}

fn unfinished_recheck(phase: RecheckState) -> Result<DriveOutcome, ProfileError> {
    match phase {
        RecheckState::Advancing => Ok(DriveOutcome::More),
        // Even a fast hash may need one poll. Keep the yield brief since
        // store and transfer notifications cannot shorten a deadline.
        RecheckState::Waiting { .. } => Ok(DriveOutcome::After(Duration::from_millis(1))),
        RecheckState::Blocked { .. } | RecheckState::Complete => {
            Err(StoreFailure::InvalidPlan.into())
        }
    }
}
