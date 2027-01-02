//! Offer only actions the current writer can still perform. Inspection
//! and removal survive the loss of the native disk worker.

use super::*;
use ito_domain::{ControlEffect, SelectionStatus};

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
                Creation::Ready if task.desired() == Desired::Run || task.recheck_requested() => {
                    vec![Dispatch]
                }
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
        let action = task.binding_action(binding);
        // A failed readback can still settle an existing grant or pause.
        // Do not resume, change the picker or open a route before retirement.
        if self.transfer == Transfer::Damaged {
            if pending
                || self.inspection.is_some()
                || matches!(action, Some(ControlEffect::Pause | ControlEffect::Stop))
            {
                ready.push(Control);
            }
            return Ok(ready);
        }
        if self.network.changed(self.shared, task)? {
            ready.push(Restrict);
        }
        // No new picker change or motion can succeed on a failed disk
        // worker. Existing grants still need inspection on this binding.
        if matches!(
            self.transfer,
            Transfer::WaitingForFiles | Transfer::Interrupted | Transfer::WaitingForSpace
        ) && task.desired() != Desired::Removed
        {
            if pending || self.inspection.is_some() {
                ready.push(Control);
            }
            // A successful path audit cannot prove that capacity has
            // returned. Wait for new intent before giving up these pins.
            if self.transfer != Transfer::WaitingForSpace {
                ready.push(Observe);
            }
            return Ok(ready);
        }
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
                if (task.desired() == Desired::Run || task.recheck_requested())
                    && self.hold.local() != Local::Metainfo
                {
                    ready.push(Recheck);
                }
            } else {
                ready.push(Checkpoint);
                if task.checkpoint_serial().is_some()
                    && task.desired() == Desired::Run
                    && !self.hold.files()
                {
                    ready.push(Sharing);
                }
            }
        }
        if self.network.confirmed(self.shared)? {
            if !ready.contains(&Restrict) {
                ready.push(Network);
            }
        } else {
            self.before_confirmation(task, binding)?;
        }
        Ok(ready)
    }
}
