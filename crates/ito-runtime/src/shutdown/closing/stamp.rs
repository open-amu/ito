//! A closed writer can carry a later pause or resume through retirement.
//! No other change may reuse the physical evidence for an older revision.

use ito_domain::{CheckpointSerial, ControlVersion, Revision, SelectionKey, Task};
use ito_ports::store::StoreFailure;

#[derive(Clone, Copy)]
pub(crate) struct Stamp {
    pub(in crate::shutdown) revision: Revision,
    pub(in crate::shutdown) serial: Option<CheckpointSerial>,
    control_version: ControlVersion,
    latest: Option<SelectionKey>,
}

impl Stamp {
    pub(super) fn from_task(task: &Task) -> Self {
        Self {
            revision: task.revision(),
            serial: task.checkpoint_serial(),
            control_version: task.control_version(),
            latest: task.latest_selection(),
        }
    }

    // A user pause or resume can arrive while a closed writer waits for
    // readers to leave. Carry the new intent without replaying a command.
    // Any intervening observation or checkpoint invalidates the evidence.
    pub(super) fn check(&self, task: &Task) -> Result<(), StoreFailure> {
        let intents = task
            .control_version()
            .get()
            .checked_sub(self.control_version.get())
            .ok_or(StoreFailure::StalePlan)?;
        if self.latest != task.latest_selection()
            || self.serial != task.checkpoint_serial()
            || self.revision.get().checked_add(intents) != Some(task.revision().get())
        {
            return Err(StoreFailure::StalePlan);
        }
        Ok(())
    }
}
