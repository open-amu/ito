//! A local edit describes a target state. Reuse the exact command after
//! refusal and look up its original receipt before reporting uncertainty.

#[cfg(test)]
mod tests;

use super::{ProfileClient, request::Submission};
use crate::{
    ControlVersion, Desired, DomainError, FileId, PlanError, ProfileError, ServiceError,
    StoreFailure, Task, TaskId,
};
use ito_ports::{
    acceptance::{
        AcceptanceStore, Admission, Command, EngineService, Pause, Receipt, Remove, Request, Resume,
    },
    watch::WatchStore,
};

pub(super) fn check_version(
    task: &Task,
    expected: Option<ControlVersion>,
) -> Result<ControlVersion, ProfileError> {
    let actual = task.control_version();
    if let Some(expected) = expected
        && expected != actual
    {
        return Err(
            ServiceError::from(PlanError::from(DomainError::VersionConflict {
                expected,
                actual,
            }))
            .into(),
        );
    }
    Ok(actual)
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl ProfileClient {
    /// Pause and cancel any pending explicit recheck, even when paused.
    /// Otherwise repeating a pause leaves its version alone. An explicit
    /// stale version always conflicts, including on a no-op.
    pub fn pause(
        &self,
        task: TaskId,
        expected: Option<ControlVersion>,
    ) -> Result<ControlVersion, ProfileError> {
        self.intent(task, expected, Desired::Paused)
    }

    /// Request progress or retry a blocked transfer. The old writer must
    /// still drain safely before a replacement can begin its full recheck.
    pub fn resume(
        &self,
        task: TaskId,
        expected: Option<ControlVersion>,
    ) -> Result<ControlVersion, ProfileError> {
        self.intent(task, expected, Desired::Run)
    }

    /// End the intent. Files remain claimed until the writer and readers
    /// have stopped. A repeated removal keeps the original version.
    pub fn remove(
        &self,
        task: TaskId,
        expected: Option<ControlVersion>,
    ) -> Result<ControlVersion, ProfileError> {
        self.intent(task, expected, Desired::Removed)
    }
}

impl ProfileClient {
    fn intent(
        &self,
        task: TaskId,
        expected: Option<ControlVersion>,
        desired: Desired,
    ) -> Result<ControlVersion, ProfileError> {
        let mut submission = Submission::default();
        self.shared.call(|| {
            let _edit = self.shared.exclusive(task)?;
            let current = self.task(task)?;
            let expected = check_version(&current, expected)?;
            if current.desired() == desired
                && !(desired == Desired::Paused && current.recheck_requested())
            {
                if desired == Desired::Run {
                    match self
                        .shared
                        .parking
                        .carry_settings(&self.shared.store, &current)
                    {
                        Err(StoreFailure::StalePlan) => return Err(StoreFailure::Busy.into()),
                        result => result?,
                    };
                    if self.shared.parking.retry(&current) {
                        self.shared.store.wake();
                    }
                }
                return Ok(expected);
            }
            let request = submission.request(self, |request| match desired {
                Desired::Paused => Command::Pause(Pause {
                    request,
                    task,
                    expected,
                }),
                Desired::Run => Command::Resume(Resume {
                    request,
                    task,
                    expected,
                }),
                Desired::Removed => Command::Remove(Remove {
                    request,
                    task,
                    expected,
                }),
            })?;
            match self.shared.service.submit(request.clone()) {
                // The paused scan needs this edit to complete retirement.
                Err(ServiceError::Planning(PlanError::Domain(DomainError::NotReady)))
                    if desired == Desired::Run =>
                {
                    Err(StoreFailure::Busy.into())
                }
                Err(ServiceError::Storage(StoreFailure::StalePlan)) => {
                    Err(StoreFailure::Busy.into())
                }
                result => self.accepted(request, None, result),
            }
        })
    }

    pub(super) fn accepted(
        &self,
        request: Request,
        members: Option<&[FileId]>,
        result: Result<Receipt, ServiceError>,
    ) -> Result<ControlVersion, ProfileError> {
        let receipt = match result {
            Err(ServiceError::Storage(StoreFailure::OutcomeUnknown)) => {
                // The command may already have won, even if the caller lost
                // its grant or shutdown made this inspection unavailable.
                let store = &*self.shared.store;
                match (request.command.clone(), members) {
                    (Command::Select(_), Some(files)) => {
                        store.selection_receipt(request, files).ok().flatten()
                    }
                    (
                        Command::Pause(_)
                        | Command::ConfigureTask(_)
                        | Command::Recheck(_)
                        | Command::Resume(_)
                        | Command::Remove(_),
                        None,
                    ) => match store.prepare(request) {
                        Ok(Admission::Replay(receipt)) => Some(receipt),
                        _ => None,
                    },
                    // A create reservation is a write, never a receipt probe.
                    _ => None,
                }
                .ok_or(StoreFailure::OutcomeUnknown)?
            }
            result => result?,
        };
        Ok(receipt.control_version)
    }
}
