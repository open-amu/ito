//! File ownership spans native handles and durable claims. No file access
//! runs inside a database transaction, even while releasing a removed task.

mod creation;
mod metainfo;
mod reader;
mod sources;
pub use sources::{SourceAdmissionError, Sources};
mod selection;
pub(crate) use selection::{LAYOUT_SLOT_BYTES, selection_bytes};

use ito_domain::{DomainError, Session, TaskId};
use ito_engine::PlanError;
use ito_ports::{
    clock::Clock,
    files::{
        Artifact, DrainLease, FileIdentity, FileRoot, FileStore, MAX_KEY_BYTES, MAX_PATH_BYTES,
        MAX_TARGETS, Manifest,
    },
    store::{CommitPlan, History, StoreFailure},
};

use crate::{WorkerError, delivery::snapshot, routing::Sessions, scheduler::Scheduler};
pub use reader::ReadLease;

// While driving an accepted task, a failed audit of the registered
// directory leaves custody unresolved. A verified different identity
// still means the caller supplied the wrong root.
pub(crate) fn verify_root(
    root: &impl FileRoot,
    expected: FileIdentity,
) -> Result<(), StoreFailure> {
    match root.identity() {
        Ok(current) if current == expected => Ok(()),
        Ok(_) => Err(StoreFailure::Unauthorized),
        Err(StoreFailure::Unauthorized) => Err(StoreFailure::Unavailable),
        Err(error) => Err(error),
    }
}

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
    sessions: Sessions,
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
            sessions: Sessions::Fixed(session),
            scheduler,
            clock,
        }
    }

    /// Reserve one backend instance per new managed task, including
    /// tasks created through [`Sources`]. Replays keep their original routing.
    pub fn per_task(
        store: &'a S,
        history: History,
        root: &'a F,
        scheduler: &'a Scheduler,
        clock: &'a (dyn Clock + Sync),
    ) -> Self {
        Self {
            store,
            history,
            root,
            sessions: Sessions::PerTask,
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
