use super::{Creation, Desired, QuarantineAction, Task, TransitionError};
use crate::{BindingId, ControlVersion, CreateAttempt, TaskId};

/// Obligation created by removing a task. None of these proves that files are idle.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Removal {
    /// Revoke the pending create. Check remaining owners before releasing the claim.
    SupersedeCreate,
    /// Keep the claim and look up this delivery. Do not send another create.
    Reconcile(CreateAttempt),
    /// Retain the inventory and arrange stops for all verified writers.
    Quarantine(QuarantineAction),
    /// Enqueue a stop for the verified binding, retaining its claim.
    Stop(BindingId),
    /// A confirmed rejection left no create to cancel. Check other owners separately.
    NoPendingCreate,
}

impl Task {
    /// Terminate the targeted intent, retaining any obligation to a possible writer.
    pub fn remove(
        &self,
        task: TaskId,
        expected: ControlVersion,
    ) -> Result<(Self, Removal), TransitionError> {
        if self.execution.task != task {
            return Err(TransitionError::TaskMismatch);
        }
        if self.control_version != expected {
            return Err(TransitionError::VersionConflict {
                expected,
                actual: self.control_version,
            });
        }
        if self.desired == Desired::Removed {
            return Err(TransitionError::AlreadyRemoved);
        }
        let mut next = self.next_revision()?;
        next.control_version = self
            .control_version
            .next()
            .ok_or(TransitionError::VersionExhausted)?;
        next.desired = Desired::Removed;
        let obligation = match self.creation {
            Creation::Ready => {
                next.creation = Creation::Superseded;
                Removal::SupersedeCreate
            }
            Creation::Dispatching(number) | Creation::Uncertain(number) => {
                Removal::Reconcile(CreateAttempt {
                    execution: self.execution,
                    number,
                })
            }
            Creation::Quarantined { attempt, .. } => {
                Removal::Quarantine(next.quarantine_action(attempt))
            }
            Creation::Bound(_, id) => Removal::Stop(id),
            Creation::Rejected(..) => Removal::NoPendingCreate,
            Creation::Superseded => return Err(TransitionError::AlreadyRemoved),
        };
        Ok((next, obligation))
    }
}
