//! A fresh dispatch can reject a missing payload. After yielding on a
//! file blocker, wait for the whole selection to return before dispatch.

use super::{ProfileError, Shared, Task, TaskBlocker};
use ito_ports::files::{FileStore, PayloadLease, WriteLease};

pub(super) fn available(
    shared: &Shared,
    task: &Task,
    reason: Option<TaskBlocker>,
) -> Result<bool, ProfileError> {
    let root = shared.root()?;
    let store = &*shared.store;
    let history = store.history();
    // Reopening clears the blocker. A fresh profile must still allow
    // refusal and reselection when a payload has been lost permanently.
    let (base, selection) = if reason == Some(TaskBlocker::Files) {
        let (base, payloads) = store.inherited_files(history, task)?;
        (base, Some(payloads))
    } else {
        (store.manifest(history, task.execution().task)?, None)
    };
    // Both temporary leases end here. Dispatch and selection still
    // require fresh pins and independent grants.
    let probe = WriteLease::acquire(&*root, base).and_then(|writer| {
        if let Some(payloads) = selection {
            let (_, base) = writer.verified();
            drop(PayloadLease::acquire(&*root, base.clone(), payloads)?);
        }
        Ok(())
    });
    match probe.map_err(ProfileError::from) {
        Ok(()) => Ok(true),
        Err(error) if Shared::terminal(&error) => Err(error),
        Err(_) => Ok(false),
    }
}
