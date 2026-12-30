//! A stopped writer and independent process exit are distinct proofs.
//! Both require exclusive custody before advancing the execution.

use super::{
    CheckpointDriver, Checkpoints, DriverResolver, History, Scheduler, StoreFailure, Task,
    WorkerError,
};
use crate::{
    scheduler::{DrainSlot, Permit},
    shutdown::Closing,
};
use ito_domain::{
    Binding, CreateAttempt, Creation, DomainError, Execution, Generation, RetirementCompletion,
    SelectionStatus, Session, TaskId,
};
use ito_engine::{PlanError, checkpoint::plan_retire};
use ito_ports::{
    checkpoint::{RetirementProof, RetirementStore, SessionExit, SessionRegistration},
    clock::MonotonicClock,
    files::{DrainLease, FileRoot},
    recovery::RecoverySurvey,
    shutdown::ShutdownDriver,
    store::CommitPlan,
};
use std::time::Duration;

/// End one execution at a time. Serialize selection, removal and driver
/// work with retirement. A pause or resume during the final drain follows
/// the task to the successor. Keep this worker across Busy retries so that
/// a successful close never triggers another flush.
///
/// An inherited choice can keep its completion while awaiting readback.
/// The successor still has to confirm priorities and recheck the files.
pub struct Retirements<'a, S, R: ?Sized> {
    checkpoints: Checkpoints<'a, S, R>,
    closing: Option<Closing>,
    damaged: Option<Execution>,
    drain_refused: bool,
}

impl<'a, S: RetirementStore, R: DriverResolver + ?Sized> Retirements<'a, S, R> {
    /// Share the open history, authenticated registry and profile scheduler.
    pub fn new(
        store: &'a S,
        history: History,
        drivers: &'a R,
        scheduler: &'a Scheduler,
        clock: &'a dyn MonotonicClock,
    ) -> Self {
        Self {
            checkpoints: Checkpoints::new(store, history, drivers, scheduler, clock),
            closing: None,
            damaged: None,
            drain_refused: false,
        }
    }

    /// Transfer a recheck worker into retirement. Release its scan budget
    /// before flushing but retain evidence against an inherited completion.
    /// Use this path for a live scan, including after metainfo refusal.
    pub fn from_checkpoints(mut checkpoints: Checkpoints<'a, S, R>) -> Self {
        checkpoints.cursor = None;
        Self {
            checkpoints,
            closing: None,
            damaged: None,
            drain_refused: false,
        }
    }

    /// Whether this worker saw a suspect piece at the final seal of
    /// this execution. The observation survives a busy drain and a lost
    /// reply. Count it only after verifying the committed successor.
    pub fn damaged_at_close(&self, execution: Execution) -> bool {
        self.damaged == Some(execution)
    }

    /// Apply the caller's backoff after a refused live retirement. If the
    /// shared file workspace was occupied, its return can end the wait early.
    /// This never reserves capacity. Check abandonment before retrying.
    pub fn wait_to_retry(&mut self, delay: Duration) -> Result<(), WorkerError> {
        if std::mem::take(&mut self.drain_refused) {
            self.checkpoints.scheduler.wait_for_file_drain(delay)?;
        } else {
            std::thread::park_timeout(delay);
        }
        Ok(())
    }

    /// Pause and flush the installed picker. Discard partial scans and
    /// carry unsent choices or pauses without a grant. Otherwise require a
    /// seal or the driver's independent proof of closure after audit failure.
    /// Keep all claims for full recheck. An unreachable root or drain returns
    /// Busy. Retry on this worker. Reread on conflict or unknown commit.
    /// Removed tasks require ordinary stop and release.
    pub fn retire<F: FileRoot>(
        &mut self,
        task_id: TaskId,
        successor: Session,
        root: &F,
    ) -> Result<Execution, WorkerError>
    where
        R::Driver: ShutdownDriver + CheckpointDriver,
    {
        self.drain_refused = false;
        let worker = &self.checkpoints;
        let history = worker.history;
        if root.profile() != history.profile {
            return Err(StoreFailure::Unauthorized.into());
        }
        let mut permit = worker.scheduler.ordinary(size_of::<Task>())?;
        let _admission = worker.scheduler.begin_admission()?;
        let task = worker.task(task_id)?;
        let Creation::Bound(number, binding_id) = task.creation() else {
            return Err(StoreFailure::UnmatchedBinding.into());
        };
        let execution = task.execution();
        let binding = Binding {
            attempt: CreateAttempt { execution, number },
            id: binding_id,
        };
        // Refuse a stale replacement or a foreign root before signalling.
        // A lost seal reply can leave a stale scan on this worker.
        // Once sealed, its committed result supersedes any partial scan.
        let completion = worker
            .measurement
            .as_ref()
            .map_or(RetirementCompletion::Preserve, |scan| {
                scan.retirement(binding, task.rechecking())
            });
        let proposal = plan(worker.store, history, &task, successor, completion)?;
        {
            let _slot = workspace(&permit, &mut self.drain_refused)?;
            let expected = worker.store.manifest(history, task_id)?.root;
            crate::files::verify_root(root, expected).map_err(custody)?;
        }
        let mut turn = permit.binding_turn(binding)?;
        let closing = self.closing.get_or_insert_with(|| Closing::new(binding));
        if closing.binding() != binding {
            return Err(StoreFailure::Busy.into());
        }
        if closing.retirement_snapshot(worker.store, history)? != task {
            return Err(StoreFailure::StalePlan.into());
        }
        {
            let _call = turn.permit().driver_turn(execution.session.instance)?;
            if !closing.pause_for_retirement(worker.drivers, history, &task)? {
                return Err(StoreFailure::Busy.into());
            }
        }
        let flush = if task.rechecking()
            || task.awaiting_pause_at_retirement(binding)
            || matches!(task.selection(), Some(SelectionStatus::Pending(_)))
        {
            closing.flush_for_retirement(&task, |binding| {
                worker.flush_for_retirement(turn.permit(), &task, binding)
            })
        } else {
            closing.flush(worker.store, history, true, |binding| {
                // The last reader may have invalidated a piece between
                // the session's last sample and the exclusive drain.
                let saved = worker.final_capture_in(turn.permit(), binding)?;
                if saved.needs_recheck() {
                    self.damaged = Some(execution);
                }
                Ok(saved)
            })
        };
        let proof = {
            let _call = turn.permit().driver_turn(execution.session.instance)?;
            closing.retire(worker.drivers, history, &task, flush)?
        };
        // The final seal may have advanced the revision. Bind the proof
        // to that exact snapshot and reserve a fresh execution number.
        let sealed = closing.retirement_snapshot(worker.store, history)?;
        let (next, commit) = if matches!(proof, RetirementProof::Unsealed(_)) {
            plan(
                worker.store,
                history,
                &sealed,
                successor,
                RetirementCompletion::Discard,
            )?
        } else if task == sealed {
            proposal
        } else {
            plan(worker.store, history, &sealed, successor, completion)?
        };
        let _slot = workspace(turn.permit(), &mut self.drain_refused)?;
        let group = worker.store.manifest(history, task_id)?;
        let lease = DrainLease::acquire(root, group).map_err(custody)?;
        worker.store.retire(history, commit, proof, &lease)?;
        self.closing = None;
        Ok(next)
    }

    /// Settle a lost create or writer using an independent process survey.
    /// Reserve the unused successor through commit. Retry Busy with fresh
    /// evidence. Reread after uncertainty, never repeat the old create.
    /// Use [Checkpoints::release_after_exit] for a removed task.
    pub fn retire_after_exit<F: FileRoot>(
        &self,
        task_id: TaskId,
        successor: Session,
        root: &F,
        survey: &dyn RecoverySurvey,
    ) -> Result<Execution, WorkerError>
    where
        R::Driver: SessionRegistration,
    {
        let worker = &self.checkpoints;
        let history = worker.history;
        if root.profile() != history.profile {
            return Err(StoreFailure::Unauthorized.into());
        }
        let permit = worker.scheduler.urgent(size_of::<(TaskId, Session)>())?;
        let _admission = worker.scheduler.begin_admission()?;
        let task = worker.task(task_id)?;
        let (next, commit) = plan(
            worker.store,
            history,
            &task,
            successor,
            RetirementCompletion::Preserve,
        )?;
        let _turn = permit.driver_turn(successor.instance)?;
        let (exit, driver) =
            SessionExit::verify(history, &task, successor, worker.drivers, survey)?;
        let _slot = permit.file_drain()?;
        let group = worker.store.manifest(history, task_id)?;
        let lease = DrainLease::acquire(root, group)?;
        exit.check_registration(driver)?;
        worker
            .store
            .retire(history, commit, RetirementProof::Exited(exit), &lease)?;
        Ok(next)
    }
}

// A busy root, driver or file lease needs its full backoff. The earlier
// root check already returned a workspace of its own in this same attempt.
fn workspace<'a>(permit: &'a Permit, refused: &mut bool) -> Result<DrainSlot<'a>, StoreFailure> {
    permit
        .file_drain()
        .inspect_err(|error| *refused = *error == StoreFailure::Busy)
}

// The root can return before a second lookup. Only these two file
// operations are repeatable. Preserve every driver and store failure.
fn custody(error: StoreFailure) -> StoreFailure {
    if error == StoreFailure::Unavailable {
        StoreFailure::Busy
    } else {
        error
    }
}

fn plan(
    store: &impl RetirementStore,
    history: History,
    task: &Task,
    successor: Session,
    completion: RetirementCompletion,
) -> Result<(Execution, CommitPlan), WorkerError> {
    let old = task.execution();
    let generation = old
        .generation
        .get()
        .checked_add(1)
        .and_then(Generation::new)
        .ok_or(PlanError::Domain(DomainError::VersionExhausted))?;
    let next = Execution {
        id: store.next_execution(history)?,
        session: successor,
        generation,
        task: old.task,
    };
    Ok((next, plan_retire(task, next, completion)?))
}
