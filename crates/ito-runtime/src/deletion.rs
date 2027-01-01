//! A confirmed removal owns its inventory even after release. File work
//! is independent of receipt delivery and never extends a caller's grant.

mod cleanup;

use crate::{ServiceError, scheduler::Scheduler};
use ito_domain::{Desired, Task, TaskId};
use ito_ports::{
    acceptance::{Command, Receipt, Request, Scope},
    deletion::{DeletionKey, DeletionPhase, DeletionStore},
    files::{MAX_SLOTS, Payload},
    store::{History, StoreFailure},
};

/// Owned by the host for one history. Each call charges the shared
/// scheduler through its last storage or filesystem observation.
///
/// ```
/// use ito_runtime::{Deletion,scheduler::Scheduler};
/// use ito_ports::{deletion::DeletionStore,store::History};
/// fn start<S: DeletionStore>(s: &S, h: History, scheduler: &Scheduler) {
///     let _ = Deletion::new(s, h, scheduler);
/// }
/// ```
/// ```compile_fail
/// use ito_runtime::Deletion;
/// fn redirect<S>(worker: &mut Deletion<'_, S>) { worker.history.epoch = unreachable!(); }
/// ```
pub struct Deletion<'a, S> {
    store: &'a S,
    history: History,
    scheduler: &'a Scheduler,
}

impl<'a, S: DeletionStore> Deletion<'a, S> {
    /// Bind to the original profile and epoch.
    pub fn new(store: &'a S, history: History, scheduler: &'a Scheduler) -> Self {
        Self {
            store,
            history,
            scheduler,
        }
    }

    fn check(&self, scope: Scope) -> Result<(), StoreFailure> {
        if scope.history() != self.history {
            return Err(StoreFailure::WrongEpoch);
        }
        Ok(())
    }

    /// Collect the entire registered set in file order under current authority.
    pub fn review(&self, scope: Scope, task: TaskId) -> Result<(Task, Vec<Payload>), StoreFailure> {
        self.check(scope)?;
        let _workspace = self.scheduler.admit_metainfo()?;
        let (current, files) = self.store.deletion_review(scope, task)?;
        if files.is_empty() || files.iter().any(|file| file.saved.is_none()) {
            return Err(StoreFailure::InvalidPlan);
        }
        Ok((current, files))
    }

    /// Reuse removal planning and the ordinary stop path. The separate store
    /// entry checks the complete original set even on a repeated submission.
    pub fn delete(
        &self,
        request: Request,
        reviewed: &Task,
        files: &[Payload],
    ) -> Result<Receipt, ServiceError> {
        self.check(request.scope)?;
        if files.len() > MAX_SLOTS {
            return Err(StoreFailure::OutOfRange.into());
        }
        let Command::Remove(remove) = request.command else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        if remove.task != reviewed.execution().task
            || remove.expected != reviewed.control_version()
            || files.is_empty()
        {
            return Err(StoreFailure::InvalidPlan.into());
        }
        let _workspace = self.scheduler.admit_metainfo()?;
        let _permit = self.scheduler.request(&request, 0)?;
        let current = self
            .store
            .task(request.scope, remove.task)?
            .ok_or(StoreFailure::Unauthorized)?;
        // A writer checkpoint can change the snapshot under an unchanged
        // intent. Plan against fresh facts. On replay the first accepted
        // snapshot remains valid only for matching the original receipt.
        let snapshot = if current.desired() == Desired::Removed {
            reviewed
        } else {
            &current
        };
        let plan = ito_engine::plan_remove(remove, Some(snapshot))?;
        match self.store.commit_deletion(request, plan, files) {
            Ok(receipt) => Ok(receipt),
            Err(StoreFailure::OutcomeUnknown) => self
                .store
                .receipt(request.scope, remove.request)
                .ok()
                .flatten()
                .filter(|r| r.task == remove.task && r.window == request.window)
                .ok_or_else(|| StoreFailure::OutcomeUnknown.into()),
            Err(error) => Err(error.into()),
        }
    }

    /// Current per-member results. A removal receipt alone proves no erase.
    pub fn status(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<Vec<(DeletionKey, DeletionPhase)>, StoreFailure> {
        self.check(scope)?;
        let _workspace = self.scheduler.admit_metainfo()?;
        self.store.deletion_status(scope, task)
    }
}
