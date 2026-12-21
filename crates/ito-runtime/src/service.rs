//! Command acceptance retries only confirmed snapshot races.

mod queue;

use std::sync::Arc;

use ito_domain::{RequestId, Session, Task, TaskId};
use ito_engine::{PlanError, plan_create, plan_pause, plan_remove, plan_resume};
use ito_ports::{
    acceptance::{
        AcceptanceStore, Admission, Assignment, Command, EngineService, Receipt, Request, Scope,
    },
    store::StoreFailure,
};

use crate::{ServiceError, scheduler::Scheduler};
pub use queue::{Queued, Reply};

/// Service bound to one selected backend session. The host owns the store's
/// lifetime. Sharing the service never grants access to the administrative port.
pub struct Service<S> {
    store: Arc<S>,
    session: Session,
    scheduler: Scheduler,
}

impl<S: AcceptanceStore> Service<S> {
    /// Inject the same storage implementation used for all reads and commits.
    pub fn new(store: Arc<S>, session: Session, scheduler: &Scheduler) -> Self {
        Self {
            store,
            session,
            scheduler: scheduler.clone(),
        }
    }

    /// Reserve the request and worst-case reply before the host queues work.
    /// Selections need their full file input, including for receipt replay.
    pub fn enqueue(&self, request: Request) -> Result<Queued<'_, S>, ServiceError> {
        if matches!(request.command, Command::Select(_)) {
            return Err(StoreFailure::InvalidPlan.into());
        }
        Queued::reserve(self, request)
    }

    fn accept(&self, request: Request) -> Result<Receipt, ServiceError> {
        // Bound contention. The only automatic retry is a known, rolled back
        // race. In particular an uncertain commit never starts another command.
        const MAX_PLANS: usize = 8;
        let _admission = self.scheduler.begin_admission()?;
        for _ in 0..MAX_PLANS {
            let facts = self.store.prepare(request)?;
            let plan = match (request.command, facts) {
                (
                    Command::Create(_)
                    | Command::Pause(_)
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
                        session: self.session,
                    };
                    plan_create(command, assignment, None, claim)?
                }
                (Command::Pause(command), Admission::Intent(task)) => {
                    plan_pause(command, task.as_ref())?
                }
                (Command::Resume(command), Admission::Intent(task)) => {
                    plan_resume(command, task.as_ref())?
                }
                (Command::Remove(command), Admission::Remove(task)) => {
                    plan_remove(command, task.as_ref())?
                }
                _ => return Err(StoreFailure::InvalidPlan.into()),
            };
            match self.store.commit(request, plan) {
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
