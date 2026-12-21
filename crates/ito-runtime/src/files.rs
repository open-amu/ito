//! File ownership spans native handles and durable claims. No file access
//! runs inside a database transaction, even while releasing a removed task.

mod reader;
mod selection;
pub(crate) use selection::{LAYOUT_SLOT_BYTES, selection_bytes};

use ito_domain::{DomainError, Session, TaskId};
use ito_engine::{PlanError, plan_create};
use ito_ports::{
    acceptance::{Admission, Assignment, Command, Receipt, Request},
    clock::Clock,
    files::{
        Artifact, DrainLease, FileRoot, FileStore, MAX_KEY_BYTES, MAX_PATH_BYTES, MAX_TARGETS,
        Manifest, Target,
    },
    store::{CommitPlan, History, StoreFailure},
};

use crate::{ServiceError, WorkerError, delivery::snapshot, scheduler::Scheduler};
pub use reader::ReadLease;

// The group count is immutable. Charge for both paths at their longest
// accepted spelling before materializing any target, including replay.
pub(crate) fn group_bytes(count: usize) -> Result<usize, StoreFailure> {
    if !(1..=MAX_TARGETS).contains(&count) {
        return Err(StoreFailure::OutOfRange);
    }
    count
        .checked_mul(size_of::<Artifact>() + MAX_KEY_BYTES + MAX_PATH_BYTES)
        .and_then(|bytes| bytes.checked_add(size_of::<Manifest>()))
        .ok_or(StoreFailure::OutOfRange)
}

/// Host operations for one authenticated profile and registered root. Keep
/// the root and shared scheduler alive until all read leases have closed.
pub struct Files<'a, S, F> {
    store: &'a S,
    history: History,
    root: &'a F,
    session: Session,
    scheduler: &'a Scheduler,
    clock: &'a (dyn Clock + Sync),
}

impl<'a, S: FileStore, F: FileRoot> Files<'a, S, F> {
    /// Select the backend for new work only. Existing executions retain
    /// their original sessions independently of this choice.
    pub fn new(
        store: &'a S,
        history: History,
        root: &'a F,
        session: Session,
        scheduler: &'a Scheduler,
        clock: &'a (dyn Clock + Sync),
    ) -> Self {
        Self {
            store,
            history,
            root,
            session,
            scheduler,
            clock,
        }
    }

    /// Group local readers for a single task, confirmed selection and caller.
    /// Opening a reader acquires the physical lock and original driver grant.
    pub fn playback<R>(
        &self,
        scope: ito_ports::acceptance::Scope,
        task: TaskId,
        selection: ito_domain::SelectionKey,
        drivers: &'a R,
    ) -> Result<crate::Playback<'a, S, F, R>, WorkerError>
    where
        S: ito_ports::playback::PlaybackStore,
        F: ito_ports::files::PayloadRoot,
        R: ito_ports::session::DriverResolver<Driver: ito_ports::playback::PlaybackDriver> + ?Sized,
    {
        if scope.history() != self.history || self.root.profile() != self.history.profile {
            return Err(StoreFailure::Unauthorized.into());
        }
        Ok(crate::Playback::new(
            self.store,
            self.root,
            self.scheduler,
            drivers,
            scope,
            task,
            selection,
        ))
    }

    /// Authenticate before preparing files. The original ordered target list
    /// forms part of the replay key. A failed commit never authorizes use of
    /// the prepared directory. Resolve an unknown outcome by receipt lookup.
    pub fn create(&self, request: Request, targets: &[Target]) -> Result<Receipt, ServiceError> {
        let Command::Create(command) = request.command else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        if request.scope.history() != self.history || self.root.profile() != self.history.profile {
            return Err(StoreFailure::Unauthorized.into());
        }
        let bytes = group_bytes(targets.len())?;
        for entry in targets {
            entry.check()?;
        }
        let _permit = self.scheduler.request(
            &request,
            bytes.checked_mul(2).ok_or(StoreFailure::OutOfRange)?,
        )?;
        let _admission = self.scheduler.begin_admission()?;
        self.root.check_targets(targets)?;
        let root = self.root.identity()?;
        let admission = self.store.prepare_files(request, root, targets.to_vec())?;
        let plan = match admission {
            Admission::Replay(receipt) => return Ok(receipt),
            Admission::Occupied(output) if output == command.download.output => {
                return Err(PlanError::OutputOccupied.into());
            }
            Admission::Create {
                task,
                execution,
                claim,
            } => {
                let assignment = Assignment {
                    task,
                    execution,
                    session: self.session,
                };
                plan_create(command, assignment, None, claim)?
            }
            _ => return Err(StoreFailure::InvalidPlan.into()),
        };
        let manifest = self.root.prepare(targets)?;
        manifest.check()?;
        if manifest.root != root || manifest.artifacts.iter().map(|a| &a.target).ne(targets) {
            return Err(StoreFailure::InvalidPlan.into());
        }
        Ok(self.store.commit_files(request, plan, manifest)?)
    }

    /// Release one removed execution without deleting its files. One profile
    /// owns one workspace for one exclusive group lock. A
    /// competing release gets Busy. The slot drops after commit. Retry after
    /// reader close or driver drain. A busy lock is never evidence of closure.
    pub fn release(&self, task: TaskId) -> Result<bool, WorkerError> {
        let permit = self.scheduler.urgent(size_of::<(TaskId, usize, bool)>())?;
        let current = snapshot(self.store, self.history, task)?;
        if current.recovery_required {
            return Ok(false);
        }
        let plan = match CommitPlan::release(&current.task) {
            Ok(plan) => plan,
            Err(DomainError::NotReady) => return Ok(false),
            Err(other) => return Err(PlanError::from(other).into()),
        };
        let _slot = permit.file_drain()?;
        let manifest = self.store.manifest(self.history, task)?;
        let drain = match DrainLease::acquire(self.root, manifest) {
            Ok(lease) => lease,
            Err(StoreFailure::Busy) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        Ok(self.store.release_files(self.history, plan, &drain)?)
    }
}
