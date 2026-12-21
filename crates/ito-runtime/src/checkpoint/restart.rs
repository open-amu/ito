//! The previous picker has no authority in the new session. Process a
//! single candidate per turn and yield to removal between turns.

use super::{
    Binding, CheckpointDriver, CheckpointStore, Checkpoints, DriverResolver, Permit, Selection,
    StoreFailure, WorkerError, Workspace, Write,
};
use crate::Delivery;
use crate::routing::resolve;
use ito_domain::{CreateAttempt, Creation, Generation, Revision, Session, TaskId};
use ito_engine::checkpoint::{plan_restart, plan_retry_restart, recheck_candidates};
use ito_ports::{
    checkpoint::{DriverFormat, Recheck},
    files::{ManagedDriver, ManagedPayload, PayloadLease, PayloadRoot, WriteLease},
    store::Claim,
};

pub(super) struct Cursor {
    binding: Binding,
    revision: Revision,
    selection: Selection,
    candidates: Vec<bool>,
    format: DriverFormat,
    offset: usize,
    permit: Permit,
}

impl<S: CheckpointStore, R: DriverResolver<Driver: CheckpointDriver> + ?Sized>
    Checkpoints<'_, S, R>
{
    /// Grant a new execution of the *same* task, after the original
    /// process has exited. The live file locks must all be reacquired.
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
        let Workspace {
            permit,
            base,
            payloads,
            ..
        } = self.workspace(&task)?;
        let _admission = self.scheduler.begin_admission()?;
        let _turn = permit.driver_turn(session.instance)?;
        let driver = resolve(self.drivers, session)?;
        let claim = Claim::held_by(&task);
        let saved = if task.rechecking() {
            self.store.candidates(self.history, &task)?
        } else {
            self.store
                .checkpoint(self.history, &task)?
                .ok_or(WorkerError::CheckpointMissing(task_id))?
        };
        let plan = if task.creation() == Creation::Ready && task.execution().session == session {
            plan_retry_restart(&task, claim, &saved, session)?
        } else {
            let fresh = self.store.next_execution(self.history)?;
            plan_restart(&task, claim, &saved, fresh, session)?
        };
        let Write::Restart(attempt, _) = *plan.write() else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        let lease = WriteLease::acquire(root, base.clone())?;
        let pins = PayloadLease::acquire(root, base, payloads)?;
        self.store.restart(self.history, plan, &lease, &pins)?;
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
        let evidence = driver.create_files(attempt, task.download(), &manifest, handle);
        delivery.finish(attempt, evidence)
    }

    /// Pump one candidate. False means more work, true means a new
    /// checkpoint was sealed. Missing pieces remain missing. Drive the existing intent after sealing.
    /// A paused task still needs an explicit resume. On failure keep this worker for retry.
    pub fn recheck(&mut self, binding: Binding) -> Result<bool, WorkerError> {
        let owner = binding.attempt.execution;
        let task = self.task(owner.task)?;
        if !task.rechecking() {
            self.cursor = None;
            return if owner.generation != Generation::FIRST
                && task.checkpoint_serial().is_some()
                && task
                    .confirmed_selection()
                    .is_some_and(|key| task.check_capture(binding, key, true).is_ok())
            {
                Ok(true)
            } else {
                Err(StoreFailure::StalePlan.into())
            };
        }
        if self.cursor.is_none() {
            let (permit, selection) = self.selection(&task, binding, true)?;
            let original = self.store.candidates(self.history, &task)?;
            let driver = resolve(self.drivers, owner.session)?;
            let format = driver.format().clone();
            let candidates = recheck_candidates(&original, &selection, &format)?;
            let offset = {
                let _turn = permit.driver_turn(owner.session.instance)?;
                usize::try_from(driver.restart_cursor(self.history, binding, &selection)?)
                    .map_err(|_| StoreFailure::OutOfRange)?
            };
            if offset > candidates.len() {
                return Err(StoreFailure::StalePlan.into());
            }
            self.cursor = Some(Cursor {
                binding,
                revision: task.revision(),
                selection,
                candidates,
                format,
                offset,
                permit,
            });
        }
        let cursor = self.cursor.as_mut().ok_or(StoreFailure::StalePlan)?;
        if binding != cursor.binding {
            return Err(StoreFailure::Busy.into());
        }
        if task.revision() != cursor.revision {
            self.cursor = None;
            return Err(StoreFailure::StalePlan.into());
        }
        let driver = resolve(self.drivers, owner.session)?;
        if driver.format() != &cursor.format {
            return Err(WorkerError::IncompatibleCheckpoint(owner.session));
        }
        if let Some(index) = cursor
            .candidates
            .iter()
            .enumerate()
            .skip(cursor.offset)
            .find_map(|(index, verified)| verified.then_some(index))
        {
            let _turn = cursor.permit.driver_turn(owner.session.instance)?;
            let piece = u32::try_from(index).map_err(|_| StoreFailure::OutOfRange)?;
            match driver.restart_piece(self.history, binding, &cursor.selection, piece)? {
                Recheck::Pending => {}
                Recheck::Verified | Recheck::Missing => {
                    cursor.offset = index.checked_add(1).ok_or(StoreFailure::OutOfRange)?
                }
            }
            return Ok(false);
        }
        // No observation exists on the new execution yet. Reload only its
        // inherited accounting baseline, never credit the previous picker.
        let cursor = self.cursor.as_ref().ok_or(StoreFailure::StalePlan)?;
        let turn = cursor.permit.driver_turn(owner.session.instance)?;
        self.seal(
            driver,
            &task,
            binding,
            cursor.selection.clone(),
            None,
            false,
        )?;
        drop(turn);
        self.cursor = None;
        Ok(true)
    }
}
