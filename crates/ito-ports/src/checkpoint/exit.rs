//! A replacement registration can speak only for itself. The host must
//! independently fence the old process before obtaining an exit proof.

use super::{Checkpoint, CheckpointDriver, CheckpointStore};
use crate::{
    files::{DrainLease, FileRoot, Manifest, Payload, PayloadLease, PayloadRoot, WriteLease},
    recovery::RecoverySurvey,
    session::DriverResolver,
    store::{CommitPlan, History, StoreFailure},
};
use alloc::vec::Vec;
use ito_domain::{Binding, Creation, Download, ManifestId, Revision, Selection, Session, Task};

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

/// Evidence for one revision and one replacement. This cannot authorize
/// a dispatch, file access or a stop reply. The store checks physical
/// custody and the exact task again before committing.
///
/// ```
/// use ito_ports::checkpoint::SessionExit;
/// fn owner(exit: &SessionExit) -> ito_domain::Binding { exit.binding() }
/// ```
/// ```compile_fail
/// use ito_ports::checkpoint::SessionExit;
/// fn forge(exit: &mut SessionExit, new: ito_domain::Session) { exit.successor = new; }
/// ```
#[derive(Debug)]
pub struct SessionExit {
    history: History,
    binding: Binding,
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
        let binding = task
            .writers()
            .bindings()
            .next()
            .ok_or(StoreFailure::Unauthorized)?;
        if task.is_released()
            || task.is_frozen()
            || task.writers().len() != 1
            || binding.attempt.execution != task.execution()
            || task.creation() != Creation::Bound(binding.attempt.number, binding.id)
            || old.instance != successor.instance
            || old.epoch.get() >= successor.epoch.get()
            || drivers.resolve(old).is_some()
        {
            return Err(StoreFailure::Unauthorized);
        }
        let inventory = survey
            .after_exit(history, old)
            .ok_or(StoreFailure::Unauthorized)?;
        if inventory.history != history
            || !inventory.sessions.contains(&old)
            || inventory.writers.iter().any(|writer| {
                let owner = writer.binding.attempt.execution;
                owner.session == old
                    || owner.session == successor
                    || owner.task == task.execution().task
                    || owner.id == task.execution().id
                    || writer.binding.id == binding.id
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
            binding,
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

    /// The single retired lifetime, including its creation attempt.
    pub fn binding(&self) -> Binding {
        self.binding
    }

    /// The verified replacement registration, never an old control target.
    pub fn successor(&self) -> Session {
        self.successor
    }

    /// Reject a different history, execution or intervening user command.
    pub fn matches(&self, history: History, task: &Task) -> bool {
        self.history == history
            && self.revision == task.revision()
            && self.binding.attempt.execution == task.execution()
            && self.download == task.download()
            && self.manifest == task.latest_selection().map(|key| key.manifest_id)
            && task.creation() == Creation::Bound(self.binding.attempt.number, self.binding.id)
            && !task.is_frozen()
            && !task.is_released()
            && task.writers().len() == 1
    }
}

/// Additional in-process settlement paths. Ordinary control, release and
/// restart transactions must not accept an unconfirmed selection as proof.
pub trait SessionExitStore: CheckpointStore {
    /// Resolve only the previously confirmed files. Reserve the layout
    /// before reading. Never use the abandoned proposal as a read grant.
    fn exit_group(
        &self,
        history: History,
        task: &Task,
        exit: &SessionExit,
    ) -> Result<(Selection, Manifest, Vec<Payload>), StoreFailure>;

    /// Load the exact compatible seal after reserving picker space.
    fn exit_checkpoint(
        &self,
        history: History,
        task: &Task,
        exit: &SessionExit,
    ) -> Result<Option<Checkpoint>, StoreFailure>;

    /// Under fresh pins, retire the old session and grant a new execution.
    /// Reread the task after any uncertain commit. Never repeat a create.
    fn restart_after_exit<F: PayloadRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        exit: SessionExit,
        lease: &WriteLease<F>,
        pins: &PayloadLease<F>,
    ) -> Result<(), StoreFailure>;

    /// Retire an already removed, bound writer while holding the exclusive
    /// drain. Release no other claim. Recheck the tombstone on uncertainty.
    fn release_after_exit<F: FileRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        exit: SessionExit,
        lease: &DrainLease<F>,
    ) -> Result<bool, StoreFailure>;
}
