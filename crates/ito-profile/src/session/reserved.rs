//! An unused session registration is sufficient for custody after exit.
//! It cannot receive a create, expose a picker or supply a checkpoint.

#[cfg(test)]
mod tests;

use super::*;
use ito_domain::{Download, ManifestId};
use ito_ports::{checkpoint::SessionRegistration, store::History};

struct Reserved<'a> {
    shared: &'a Shared,
    task: &'a Task,
    session: Session,
}

impl DriverSession for Reserved<'_> {
    fn session(&self) -> Session {
        self.session
    }
}

impl SessionRegistration for Reserved<'_> {
    fn registered_for(
        &self,
        history: History,
        download: Download,
        manifest: Option<ManifestId>,
    ) -> bool {
        self.shared.store.history() == history
            && self.task.download() == download
            && self.task.latest_selection().map(|key| key.manifest_id) == manifest
    }
}

pub(super) fn settle(
    shared: &Shared,
    task: &Task,
    session: Session,
    root: &Root,
) -> Result<(), ProfileError> {
    shared.lock.register(session)?;
    let reserved = Reserved {
        shared,
        task,
        session,
    };
    let result = reserved.settle(root);
    shared.lock.retire(session)?;
    result
}

impl Reserved<'_> {
    fn settle(&self, root: &Root) -> Result<(), ProfileError> {
        let shared = self.shared;
        let task_id = self.task.execution().task;

        let mut delay = Duration::from_millis(10);
        loop {
            let reason = match shared.exclusive(task_id) {
                Ok(edit) => {
                    let result = self.attempt(root);
                    drop(edit);
                    match result {
                        Ok(()) => return Ok(()),
                        Err(ProfileError::Storage(
                            StoreFailure::Busy
                            | StoreFailure::StalePlan
                            | StoreFailure::OutcomeUnknown,
                        )) => crate::coordinator::Parked::Files,
                        Err(error) => return Err(error),
                    }
                }
                Err(ProfileError::Storage(StoreFailure::Busy)) => crate::coordinator::Parked::Retry,
                Err(error) => return Err(error),
            };
            // The edit or a commit with an unknown outcome can supersede
            // this registration. Reload before trying the same epoch again.
            if shared.abandoned.load(Ordering::Acquire) {
                return Err(StoreFailure::StalePlan.into());
            }
            match shared.task(task_id) {
                Ok(current)
                    if current.is_released() || current.execution().session == self.session =>
                {
                    return Ok(());
                }
                Ok(current) if current == *self.task => {
                    shared.parking.set(&current, Report::Waiting(reason), None)
                }
                Ok(_) => return Err(StoreFailure::StalePlan.into()),
                Err(ProfileError::Storage(StoreFailure::Busy)) => {}
                Err(error) => return Err(error),
            }
            std::thread::park_timeout(delay);
            delay = delay.saturating_mul(2).min(Duration::from_secs(1));
        }
    }

    fn attempt(&self, root: &Root) -> Result<(), ProfileError> {
        let shared = self.shared;
        let task_id = self.task.execution().task;
        if shared.task(task_id)? != *self.task {
            return Err(StoreFailure::StalePlan.into());
        }
        let store = &*shared.store;
        let history = store.history();
        if self.task.desired() == Desired::Removed {
            let done = Checkpoints::new(store, history, self, &shared.scheduler, &shared.clock)
                .release_after_exit(task_id, self.session, root, &shared.lock)?;
            if !done {
                return Err(StoreFailure::Busy.into());
            }
        } else {
            Retirements::new(store, history, self, &shared.scheduler, &shared.clock)
                .retire_after_exit(task_id, self.session, root, &shared.lock)?;
        }
        Ok(())
    }
}
