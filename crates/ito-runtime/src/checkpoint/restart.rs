//! The previous picker has no authority in the new session. Reacquire the
//! complete physical group before committing a replacement execution.

use super::{
    CheckpointDriver, CheckpointStore, Checkpoints, DriverResolver, StoreFailure, WorkerError,
    Workspace, Write,
};
use crate::Delivery;
use crate::routing::resolve;
use ito_domain::{CreateAttempt, Creation, Session, TaskId};
use ito_engine::checkpoint::{plan_restart, plan_retry_restart};
use ito_ports::{
    files::{ManagedDriver, ManagedPayload, PayloadLease, PayloadRoot, WriteLease},
    store::Claim,
};

impl<S: CheckpointStore, R: DriverResolver<Driver: CheckpointDriver> + ?Sized>
    Checkpoints<'_, S, R>
{
    /// Grant a new execution of the *same* task, after the original
    /// process has exited. The live file locks must all be reacquired.
    /// Register the saved content before retrying an identity mismatch.
    /// Supply metainfo for an upgraded task before requesting a writer.
    /// Never retry an ambiguous create. Only a conclusive inventory can
    /// return an unbound grant to Ready. The original session retries that
    /// execution. A newer session must take a new generation and fresh pins,
    /// even if the earlier grant never reached selection readback.
    /// Complete metadata discovery, drive pause and verify the inherited
    /// selection before calling [Self::recheck].
    pub fn restart<F: PayloadRoot>(
        &self,
        task_id: TaskId,
        session: Session,
        root: &F,
    ) -> Result<CreateAttempt, WorkerError>
    where
        R::Driver: ManagedDriver<F::WriteHandle>,
        F::PayloadHandle: ManagedPayload,
    {
        let task = self.task(task_id)?;
        let mut permit = self.scheduler.ordinary(size_of::<super::Task>())?;
        let workspace = self.workspace(&mut permit, &task, super::budget::GroupRead::Restart)?;
        let _admission = self.scheduler.begin_admission()?;
        let _turn = permit.driver_turn(session.instance)?;
        let driver = resolve(self.drivers, session)?;
        let claim = Claim::held_by(&task);
        let saved = if task.rechecking() {
            self.store.candidates(self.history, &task)?
        } else {
            self.store
                .restart_checkpoint(self.history, &task)?
                .ok_or(WorkerError::CheckpointMissing(task_id))?
        };
        let plan = if task.creation() == Creation::Ready && task.execution().session == session {
            plan_retry_restart(&task, claim, &saved, session)?
        } else {
            let fresh = self.store.next_execution(self.history)?;
            plan_restart(&task, claim, &saved, fresh, session)?
        };
        self.handoff(
            root,
            driver,
            workspace,
            plan,
            |plan, lease, pins, content_id| {
                self.store
                    .restart(self.history, plan, lease, pins, content_id)
            },
        )
    }

    pub(super) fn handoff<F: PayloadRoot>(
        &self,
        root: &F,
        driver: &R::Driver,
        workspace: Workspace,
        plan: ito_ports::store::CommitPlan,
        commit: impl FnOnce(
            ito_ports::store::CommitPlan,
            &WriteLease<F>,
            &PayloadLease<F>,
            Option<ito_ports::sources::ContentId>,
        ) -> Result<(), StoreFailure>,
    ) -> Result<CreateAttempt, WorkerError>
    where
        R::Driver: ManagedDriver<F::WriteHandle>,
        F::PayloadHandle: ManagedPayload,
    {
        let Workspace { base, payloads, .. } = workspace;
        let download = plan.next().download();
        let Write::Restart(attempt, _) = *plan.write() else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        let content_id = driver.content_id();
        self.store
            .metainfo_status(self.history, attempt.execution.task)?
            .check_registration(content_id)?;
        let lease = WriteLease::acquire(root, base.clone())?;
        let pins = PayloadLease::acquire(root, base, payloads)?;
        commit(plan, &lease, &pins, content_id)?;
        let (manifest, handle) = lease.into_handle();
        let delivery = Delivery::new(self.store, self.history, self.drivers, self.scheduler);
        // The create receives the base only. Normal selection control will
        // re-pin the group after the new backend has matched its layout.
        if let Err(error) = pins.into_handle().close() {
            delivery.finish(
                attempt,
                ito_ports::delivery::CreateEvidence::OutcomeUnknown(attempt),
            )?;
            return Err(error.into());
        }
        let evidence = driver.create_files(attempt, download, &manifest, handle);
        delivery.finish(attempt, evidence)
    }
}
