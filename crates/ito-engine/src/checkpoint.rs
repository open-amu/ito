//! Compare observations with the complete task and selection. Even an
//! intact predecessor supplies candidates only, never new possession.

extern crate alloc;

#[cfg(test)]
mod tests;

use crate::PlanError;
use alloc::{vec, vec::Vec};
use ito_domain::{
    Attempt, Binding, ByteRange, CheckpointSerial, Completion, CreateAttempt, DomainError,
    Execution, ExecutionId, Generation, PieceMap, Selection, Session, SharingInterval,
    SharingSample, SharingStats, Task,
};
use ito_ports::{
    checkpoint::{Capture, Checkpoint, DriverFormat},
    store::{Claim, CommitPlan},
};

/// Reuse bit positions only with matching semantics. On a format change
/// inspect every piece intersecting a selected payload instead. The selection
/// version resets across executions, but the layout and file IDs must match.
/// These bits describe work to schedule and never prove possession.
pub fn recheck_candidates(
    saved: &Checkpoint,
    installed: &Selection,
    format: &DriverFormat,
) -> Result<Vec<bool>, PlanError> {
    let manifest = installed.manifest();
    if saved.selection().manifest() != manifest {
        return Err(DomainError::ManifestChanged.into());
    }
    if saved.selection().files() != installed.files() {
        return Err(DomainError::InvalidSelection.into());
    }
    let scan_all = saved.format() != format;
    // Checkpoint construction already bounds the immutable layout's full
    // piece count. Shared boundary pieces appear once, even for disjoint IDs.
    let mut candidates = vec![false; saved.verified().len()];
    for &file_id in installed.files() {
        let file = manifest.file(file_id)?;
        if file.length() == 0 {
            continue;
        }
        let range = PieceMap::new(file, ByteRange::new(0, file.length())?)?;
        for index in range.piece_indices() {
            let index = usize::try_from(index).map_err(|_| DomainError::RangeOverflow)?;
            candidates[index] = scan_all || saved.verified()[index];
        }
    }
    Ok(candidates)
}

/// Use a full, filtered picker observation only for the confirmed writer.
/// The decision grants no file lease and cannot authorize sharing.
pub fn completion(
    task: &Task,
    binding: Binding,
    selection: &Selection,
    capture: &Capture,
) -> Result<Completion, PlanError> {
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
    Ok(choice.completion(
        selection.manifest_id(),
        selection_version,
        &capture.verified,
    )?)
}

/// Use the original cumulative sample as the only baseline. Transfers
/// on a replacement writer start at zero, with an unobserved crash tail.
/// Upload and active-time increments require independent sharing evidence.
pub fn sample(
    binding: Binding,
    downloaded_bytes: u64,
    monotonic_ms: u64,
    previous: Option<&SharingStats>,
) -> Result<SharingStats, PlanError> {
    let baseline = SharingSample {
        binding,
        monotonic_ms: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
    };
    let stats = match previous {
        Some(prior) if prior.last_sample().binding == binding => prior.clone(),
        Some(prior) => prior.restart_with_gap(baseline)?,
        None if binding.attempt.execution.generation.get() == 1 => SharingStats::new(baseline),
        None => return Err(DomainError::InvalidSharingHistory.into()),
    };
    let last = stats.last_sample();
    if downloaded_bytes == last.downloaded_bytes {
        return Ok(stats);
    }
    let now = SharingSample {
        monotonic_ms,
        downloaded_bytes,
        ..*last
    };
    Ok(stats.observe(now, SharingInterval::Inactive)?)
}

/// Create the next flushed snapshot. Replaying an identical, still-current
/// readback consumes neither a serial nor a revision.
pub fn plan_checkpoint(
    task: &Task,
    choice: Selection,
    capture: Capture,
    stats: SharingStats,
    previous: Option<&Checkpoint>,
) -> Result<Option<CommitPlan>, PlanError> {
    let binding = stats.last_sample().binding;
    task.check_capture(binding, choice.key(), true)?;
    if let Some(saved) = previous
        && Some(saved.serial()) == task.checkpoint_serial()
        && saved.binding() == binding
        && saved.matches(&choice, &capture)
        && saved.stats() == &stats
    {
        return Ok(None);
    }
    let serial = task
        .checkpoint_serial()
        .map_or(0, CheckpointSerial::get)
        .checked_add(1)
        .and_then(CheckpointSerial::new)
        .ok_or(DomainError::VersionExhausted)?;
    let snapshot = Checkpoint::new(serial, binding, choice, capture, stats)
        .map_err(|_| DomainError::UnconfirmedSelection)?;
    Ok(Some(CommitPlan::checkpoint(task, snapshot)?))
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
    let attempt = CreateAttempt {
        execution,
        number: Attempt::new(1).ok_or(DomainError::UnexpectedAttempt)?,
    };
    Ok(CommitPlan::restart(task, snapshot, attempt)?)
}
