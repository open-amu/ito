//! A replacement registration can speak only for itself. The host must
//! independently fence the old process before obtaining an exit proof.

use super::CheckpointDriver;
use crate::{
    recovery::RecoverySurvey,
    session::DriverResolver,
    store::{History, StoreFailure},
};
use ito_domain::{Binding, CreateAttempt, Creation, Download, ManifestId, Revision, Session, Task};

/// An exclusively reserved replacement. The host must keep it unused
/// throughout survey, custody checks and commit.
pub trait SessionRegistration: CheckpointDriver {
    /// Check only the successor's registration. This cannot attest the
    /// predecessor's death or grant any file or network rights.
    fn registered_for(
        &self,
        history: History,
        download: Download,
        manifest: Option<ManifestId>,
    ) -> bool;
}

/// The exact lifetime or unanswered call covered by a session survey.
/// Neither variant alone proves that the process has exited.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExitTarget {
    /// One previously verified writer.
    Bound(Binding),
    /// No reply was recorded. The call may still have created a writer.
    Uncertain(CreateAttempt),
}

impl ExitTarget {
    fn current(task: &Task) -> Option<Self> {
        if task.is_frozen() || task.is_released() {
            return None;
        }
        let attempt = |number| CreateAttempt {
            execution: task.execution(),
            number,
        };
        match task.creation() {
            Creation::Bound(number, id) => Some(Self::Bound(Binding {
                attempt: attempt(number),
                id,
            })),
            Creation::Uncertain(number) => Some(Self::Uncertain(attempt(number))),
            _ => None,
        }
    }
}

/// Evidence for one revision and one replacement. This cannot authorize
/// a dispatch, file access or a stop reply. The store checks physical
/// custody and the exact task again before committing.
///
/// ```
/// use ito_ports::checkpoint::SessionExit;
/// fn owner(exit: &SessionExit) -> ito_ports::checkpoint::ExitTarget { exit.target() }
/// ```
/// ```compile_fail
/// use ito_ports::checkpoint::SessionExit;
/// fn forge(exit: &mut SessionExit, new: ito_domain::Session) { exit.successor = new; }
/// ```
#[derive(Debug)]
pub struct SessionExit {
    history: History,
    target: ExitTarget,
    revision: Revision,
    successor: Session,
    download: Download,
    manifest: Option<ManifestId>,
}

impl SessionExit {
    /// Verify the host's process attestation and query the unused successor.
    /// On uncertainty keep the original obligations and survey again.
    pub fn verify<'a, R: DriverResolver<Driver: SessionRegistration> + ?Sized>(
        history: History,
        task: &Task,
        successor: Session,
        drivers: &'a R,
        survey: &dyn RecoverySurvey,
    ) -> Result<(Self, &'a R::Driver), StoreFailure> {
        let old = task.execution().session;
        let target = ExitTarget::current(task).ok_or(StoreFailure::Unauthorized)?;
        if old.instance != successor.instance
            || old.epoch.get() >= successor.epoch.get()
            || drivers.resolve(old).is_some()
        {
            return Err(StoreFailure::Unauthorized);
        }
        let inventory = survey
            .after_execution_exit(history, task.execution())
            .ok_or(StoreFailure::Unauthorized)?;
        if inventory.history != history
            || !inventory.sessions.contains(&old)
            || inventory.writers.iter().any(|writer| {
                let owner = writer.binding.attempt.execution;
                owner.session == old
                    || owner.session == successor
                    || owner.task == task.execution().task
                    || owner.id == task.execution().id
                    || matches!(target, ExitTarget::Bound(binding) if writer.binding.id == binding.id)
                    || !inventory.sessions.contains(&owner.session)
                    || writer.output == task.download().output
            })
        {
            return Err(StoreFailure::Unauthorized);
        }
        let driver = drivers
            .resolve(successor)
            .ok_or(StoreFailure::Unauthorized)?;
        let manifest = task.latest_selection().map(|key| key.manifest_id);
        let proof = Self {
            history,
            target,
            revision: task.revision(),
            successor,
            download: task.download(),
            manifest,
        };
        proof.check_registration(driver)?;
        Ok((proof, driver))
    }

    /// Repeat immediately before committing while the host still owns the
    /// registration. Do not route a second lookup to a replacement object.
    pub fn check_registration<D: SessionRegistration + ?Sized>(
        &self,
        driver: &D,
    ) -> Result<(), StoreFailure> {
        if driver.session() != self.successor
            || !driver.registered_for(self.history, self.download, self.manifest)
        {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(())
    }

    /// The exact writer or creation attempt covered by this proof.
    pub fn target(&self) -> ExitTarget {
        self.target
    }

    /// The verified replacement registration, never an old control target.
    pub fn successor(&self) -> Session {
        self.successor
    }

    /// Reject a different history, execution or intervening user command.
    pub fn matches(&self, history: History, task: &Task) -> bool {
        self.history == history
            && self.revision == task.revision()
            && ExitTarget::current(task) == Some(self.target)
            && self.download == task.download()
            && self.manifest == task.latest_selection().map(|key| key.manifest_id)
    }
}
