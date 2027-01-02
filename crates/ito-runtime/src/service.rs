//! Command acceptance retries only confirmed snapshot races.

mod queue;
mod trackers;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use ito_domain::{RequestId, Session, Task, TaskId};
use ito_engine::{
    PlanError, plan_configure_task, plan_create, plan_pause, plan_remove, plan_request_recheck,
    plan_resume,
};
use ito_ports::{
    acceptance::{
        AcceptanceStore, Admission, Assignment, Command, EngineService, Receipt, Request, Scope,
    },
    store::{CommitPlan, StoreFailure},
};

use crate::{ServiceError, routing::Sessions, scheduler::Scheduler};
pub use queue::{Queued, Reply};

/// Service with one routing policy for new tasks. The host owns the store's
/// lifetime. Sharing the service never grants access to the administrative port.
pub struct Service<S> {
    store: Arc<S>,
    sessions: Sessions,
    scheduler: Scheduler,
}

impl<S: AcceptanceStore> Service<S> {
    /// Keep the host's fixed backend session for every new task.
    pub fn new(store: Arc<S>, session: Session, scheduler: &Scheduler) -> Self {
        Self {
            store,
            sessions: Sessions::Fixed(session),
            scheduler: scheduler.clone(),
        }
    }

    /// Bind a fresh instance to each newly allocated task. A replay
    /// retains the existing execution, including a previous host session.
    pub fn per_task(store: Arc<S>, scheduler: &Scheduler) -> Self {
        Self {
            store,
            sessions: Sessions::PerTask,
            scheduler: scheduler.clone(),
        }
    }

    /// Reserve the request and worst-case reply before the host queues work.
    /// File selections and tracker edits require the matching attachment.
    pub fn enqueue(&self, request: Request) -> Result<Queued<'_, S>, ServiceError> {
        if request.command.requires_attachment() {
            return Err(StoreFailure::InvalidPlan.into());
        }
        Queued::reserve(self, request)
    }

    fn accept(&self, request: Request) -> Result<Receipt, ServiceError> {
        self.accept_with(
            request.clone(),
            || self.store.prepare(request.clone()),
            |plan| self.store.commit(request.clone(), plan),
        )
    }

    fn accept_with(
        &self,
        request: Request,
        prepare: impl Fn() -> Result<Admission, StoreFailure>,
        commit: impl Fn(CommitPlan) -> Result<Receipt, StoreFailure>,
    ) -> Result<Receipt, ServiceError> {
        // Bound contention. The only automatic retry is a known, rolled back
        // race. In particular an uncertain commit never starts another command.
        const MAX_PLANS: usize = 8;
        let _admission = self.scheduler.begin_admission()?;
        for _ in 0..MAX_PLANS {
            let facts = prepare()?;
            let plan = match (request.command.clone(), facts) {
                (
                    Command::Create(_)
                    | Command::ConfigureTask(_)
                    | Command::Pause(_)
                    | Command::Recheck(_)
                    | Command::Resume(_)
                    | Command::Remove(_),
                    Admission::Replay(receipt),
                ) => return Ok(receipt),
                (Command::Create(command), Admission::Occupied(output))
                    if output == command.download.output =>
                {
                    return Err(PlanError::OutputOccupied.into());
                }
                (
                    Command::Create(command),
                    Admission::Create {
                        task,
                        execution,
                        claim,
                    },
                ) => {
                    let assignment = Assignment {
                        task,
                        execution,
                        session: self.sessions.assign(request.scope.history(), task)?,
                    };
                    plan_create(command, assignment, None, claim)?
                }
                (Command::Pause(command), Admission::Intent(task)) => {
                    plan_pause(command, task.as_ref())?
                }
                (Command::ConfigureTask(command), Admission::Intent(task)) => {
                    plan_configure_task(command, task.as_ref())?
                }
                (Command::Recheck(command), Admission::Intent(task)) => {
                    plan_request_recheck(command, task.as_ref())?
                }
                (Command::Resume(command), Admission::Intent(task)) => {
                    plan_resume(command, task.as_ref())?
                }
                (Command::Remove(command), Admission::Remove(task)) => {
                    plan_remove(command, task.as_ref())?
                }
                _ => return Err(StoreFailure::InvalidPlan.into()),
            };
            match commit(plan) {
                Err(StoreFailure::StalePlan) => continue,
                result => return result.map_err(Into::into),
            }
        }
        Err(StoreFailure::StalePlan.into())
    }
}

impl<S: AcceptanceStore> EngineService for Service<S> {
    type Error = ServiceError;

    fn submit(&self, request: Request) -> Result<Receipt, ServiceError> {
        self.enqueue(request)?.run().result()
    }

    fn receipt(&self, scope: Scope, request: RequestId) -> Result<Option<Receipt>, ServiceError> {
        let bytes =
            size_of::<(Scope, RequestId)>() + size_of::<Result<Option<Receipt>, ServiceError>>();
        let _permit = self.scheduler.ordinary(bytes)?;
        Ok(self.store.receipt(scope, request)?)
    }

    fn task(&self, scope: Scope, task: TaskId) -> Result<Option<Task>, ServiceError> {
        let bytes = size_of::<(Scope, TaskId)>() + size_of::<Result<Option<Task>, ServiceError>>();
        let _permit = self.scheduler.ordinary(bytes)?;
        Ok(self.store.task(scope, task)?)
    }
}
