//! A fresh dispatch can reject a missing payload. After yielding on a
//! file blocker, wait for the whole selection to return before dispatch.

use super::{ProfileError, Shared, Task};
use ito_ports::files::{FileStore, PayloadLease, WriteLease};

pub(super) fn available(
    shared: &Shared,
    task: &Task,
    audit_payloads: bool,
    displaced: bool,
) -> Result<bool, ProfileError> {
    let store = &*shared.store;
    let history = store.history();
    // Reopening clears the blocker. A fresh profile must still allow
    // refusal and reselection when a payload has been lost permanently.
    let (base, selection) = if displaced {
        let (base, payloads) = store.displaced_files(history, task)?;
        (base, Some(payloads))
    } else if audit_payloads {
        let (base, payloads) = store.inherited_files(history, task)?;
        (base, Some(payloads))
    } else {
        (store.manifest(history, task.execution().task)?, None)
    };
    // Both temporary leases end here. Dispatch and selection still
    // require fresh pins and independent grants.
    let roots = shared.roots()?;
    let root = &*roots.by_token(base.root)?.root;
    let probe = WriteLease::acquire(root, base).and_then(|writer| {
        if let Some(payloads) = selection {
            let (_, base) = writer.verified();
            drop(PayloadLease::acquire(root, base.clone(), payloads)?);
        }
        Ok(())
    });
    match probe.map_err(ProfileError::from) {
        Ok(()) => Ok(true),
        Err(error) if Shared::terminal(&error) => Err(error),
        Err(_) => Ok(false),
    }
}
