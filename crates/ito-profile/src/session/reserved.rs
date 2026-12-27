//! An unused session registration is sufficient for custody after exit.
//! It cannot receive a create, expose a picker or supply a checkpoint.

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
        let store = &*shared.store;
        let history = store.history();
        let worker = Retirements::new(store, history, self, &shared.scheduler, &shared.clock);
        let mut delay = Duration::from_millis(10);
        loop {
            let edit = shared.exclusive(task_id)?;
            if shared.task(task_id)? != *self.task {
                return Err(StoreFailure::StalePlan.into());
            }
            let result = if self.task.desired() == Desired::Removed {
                Checkpoints::new(store, history, self, &shared.scheduler, &shared.clock)
                    .release_after_exit(task_id, self.session, root, &shared.lock)
                    .and_then(|done| {
                        if done {
                            Ok(())
                        } else {
                            Err(StoreFailure::Busy.into())
                        }
                    })
            } else {
                worker
                    .retire_after_exit(task_id, self.session, root, &shared.lock)
                    .map(|_| ())
            };
            drop(edit);
            match result {
                Ok(()) => return Ok(()),
                Err(WorkerError::Storage(
                    StoreFailure::Busy | StoreFailure::StalePlan | StoreFailure::OutcomeUnknown,
                )) => {
                    let current = shared.task(task_id)?;
                    if current.is_released() || current.execution().session == self.session {
                        return Ok(());
                    }
                    if current != *self.task || shared.abandoned.load(Ordering::Acquire) {
                        return Err(StoreFailure::StalePlan.into());
                    }
                    shared.reports.set(&current, Some(TaskBlocker::Files), None);
                    std::thread::park_timeout(delay);
                    delay = delay.saturating_mul(2).min(Duration::from_secs(1));
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
}
