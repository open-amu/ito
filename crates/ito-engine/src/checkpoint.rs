//! Compare observations with the complete task and selection. Even an
//! intact predecessor supplies candidates only, never new possession.

mod meter;
mod recheck;
pub use meter::{sample, sample_capture, sample_task_capture};
pub use recheck::{plan_full_recheck, plan_recheck, recheck_candidates};

#[cfg(test)]
mod tests;

use crate::PlanError;
use ito_domain::{
    Attempt, Binding, CheckpointSerial, Completion, CreateAttempt, DomainError, Execution,
    ExecutionId, Generation, Selection, SelectionProgress, Session, Task,
};
use ito_ports::{
    checkpoint::{Capture, Checkpoint, MeterBaseline},
    store::{Claim, CommitPlan},
};

/// Use a full, filtered picker observation only for the confirmed writer.
/// The decision grants no file lease and cannot authorize sharing.
pub fn completion(
    task: &Task,
    binding: Binding,
    selection: &Selection,
    capture: &Capture,
) -> Result<Completion, PlanError> {
    Ok(progress(task, binding, selection, capture)?.completion())
}

/// Measure the live selection and its verdict from the same filtered picker.
pub fn progress(
    task: &Task,
    binding: Binding,
    selection: &Selection,
    capture: &Capture,
) -> Result<SelectionProgress, PlanError> {
    task.check_capture(binding, selection.key(), false)?;
    if capture.needs_recheck && capture.verified.iter().all(|v| *v) {
        return Err(DomainError::UnconfirmedSelection.into());
    }
    let manifest = selection.manifest();
    let selection_version = selection.selection_version();
    let choice = selection.confirm(
        manifest,
        selection_version,
        &selection.priorities(manifest)?,
    )?;
    Ok(choice.progress(
        selection.manifest_id(),
        selection_version,
        &capture.verified,
    )?)
}

/// Create the next snapshot. Replaying an identical, still-current
/// readback consumes neither a serial nor a revision.
pub fn plan_checkpoint(
    task: &Task,
    choice: Selection,
    capture: Capture,
    baseline: MeterBaseline,
    previous: Option<&Checkpoint>,
) -> Result<Option<CommitPlan>, PlanError> {
    let binding = baseline.stats().last_sample().binding;
    task.check_checkpoint(binding, choice.key())?;
    if let Some(saved) = previous
        // The first seal of an upgraded task supplies the missing result.
        && task.completion().is_some()
        && Some(saved.serial()) == task.checkpoint_serial()
        && saved.binding() == binding
        && saved.matches(&choice, &capture)
        && saved.baseline() == &baseline
    {
        return Ok(None);
    }
    let snapshot = next_snapshot(task, choice, capture, baseline)?;
    Ok(Some(CommitPlan::checkpoint(task, snapshot)?))
}

pub(crate) fn next_snapshot(
    task: &Task,
    choice: Selection,
    capture: Capture,
    baseline: MeterBaseline,
) -> Result<Checkpoint, PlanError> {
    let binding = baseline.stats().last_sample().binding;
    let serial = task
        .checkpoint_serial()
        .map_or(0, CheckpointSerial::get)
        .checked_add(1)
        .and_then(CheckpointSerial::new)
        .ok_or(DomainError::VersionExhausted)?;
    let snapshot = Checkpoint::new(serial, binding, choice, capture, baseline)
        .map_err(|_| DomainError::UnconfirmedSelection)?;
    Ok(snapshot)
}

/// Plan one retirement without granting a writer. The retirement store
/// rechecks the original claim, exit or closure and the drained file group.
pub fn plan_retire(
    task: &Task,
    next: Execution,
    completion: ito_domain::RetirementCompletion,
) -> Result<CommitPlan, PlanError> {
    Ok(CommitPlan::retire(task, next, completion)?)
}

/// Retry only in the session covered by the proof of non-execution.
/// An ambiguous first grant cannot be used to derive this plan.
pub fn plan_retry_restart(
    task: &Task,
    claim: Claim,
    snapshot: &Checkpoint,
    session: Session,
) -> Result<CommitPlan, PlanError> {
    if claim != Claim::held_by(task) {
        return Err(PlanError::OwnershipUnverified);
    }
    if task.execution().session != session {
        return Err(DomainError::StaleExecution.into());
    }
    Ok(CommitPlan::retry_restart(task, snapshot)?)
}

/// Preserve task identity and intent while issuing a new execution and
/// attempt. The store must compare the previous checkpoint and live pins.
pub fn plan_restart(
    task: &Task,
    claim: Claim,
    snapshot: &Checkpoint,
    execution_id: ExecutionId,
    session: Session,
) -> Result<CommitPlan, PlanError> {
    let attempt = replacement(task, claim, execution_id, session)?;
    Ok(CommitPlan::restart(task, snapshot, attempt)?)
}

/// Plan a fresh execution from the last confirmed seal. The pending
/// priorities of the dead writer are never candidates for inheritance.
pub fn plan_restart_after_exit(
    task: &Task,
    claim: Claim,
    snapshot: &Checkpoint,
    execution_id: ExecutionId,
    exit: &ito_ports::checkpoint::SessionExit,
) -> Result<CommitPlan, PlanError> {
    let attempt = replacement(task, claim, execution_id, exit.successor())?;
    Ok(CommitPlan::restart_after_exit(
        task, snapshot, attempt, exit,
    )?)
}

fn replacement(
    task: &Task,
    claim: Claim,
    execution_id: ExecutionId,
    session: Session,
) -> Result<CreateAttempt, PlanError> {
    if claim != Claim::held_by(task) {
        return Err(PlanError::OwnershipUnverified);
    }
    let old = task.execution();
    let generation = old
        .generation
        .get()
        .checked_add(1)
        .and_then(Generation::new)
        .ok_or(DomainError::VersionExhausted)?;
    let execution = Execution {
        task: old.task,
        id: execution_id,
        session,
        generation,
    };
    Ok(CreateAttempt {
        execution,
        number: Attempt::new(1).ok_or(DomainError::UnexpectedAttempt)?,
    })
}
