//! Completed tasks retain their claims while parked. A failed file drain
//! delays only the affected task unless the whole profile has lost authority.

use super::{
    Arc, Instant, Ordering, PAGE, ProfileError, Shared, Slots, StoreFailure, Task, TaskBlocker,
};
use crate::reading::reread;
use ito_domain::{Creation, Desired};
use ito_ports::{
    control::ControlStore,
    delivery::DeliverySnapshot,
    files::{FileStore, WriteLease},
    recovery::{RecoveryStore, RecoverySurvey},
    sources::{MetainfoStatus, MetainfoStore},
};

pub(super) fn assign(
    slots: &mut Slots,
    shared: &Arc<Shared>,
    snapshot: &DeliverySnapshot,
) -> Result<Option<TaskBlocker>, ProfileError> {
    let task = &snapshot.task;
    let owner = task.execution();
    let task_id = owner.task;
    let history = shared.store.history();
    if task.is_released() {
        slots.forget(shared, task_id);
        return Ok(None);
    }
    if slots.retrying(task_id, task.control_version(), Instant::now()) {
        return Ok(None);
    }
    // The task and restore barrier came from one transaction. Completing a
    // survey wakes another scan. Actual sends still need fresh store grants.
    if task.frozen_after_restore() || snapshot.recovery_required {
        return Ok(Some(TaskBlocker::Restore));
    }
    if task.is_frozen() {
        return Ok(Some(TaskBlocker::Frozen));
    }
    match task.creation() {
        Creation::Ready | Creation::Superseded | Creation::Rejected(..) => {
            if task.desired() == Desired::Removed {
                release(slots, shared, task)?;
                return Ok(None);
            }
            // Retirement preserves the control version. Keep a refused
            // choice or failed scan visible until a command or reopen.
            let (reason, completion) = shared.reports.get(task);
            if task.creation() == Creation::Ready
                && (reason == Some(TaskBlocker::MetainfoUnconfirmed)
                    || (reason == Some(TaskBlocker::Files) && task.selection().is_none()))
            {
                return Ok(None);
            }
            if matches!(
                shared.store.metainfo_status(history, task_id)?,
                MetainfoStatus::Absent | MetainfoStatus::Legacy
            ) {
                return Ok(Some(TaskBlocker::MissingMetainfo));
            }
            if task.desired() == Desired::Paused {
                shared.reports.set(task, None, None);
                return Ok(None);
            }
            if task.creation() != Creation::Ready {
                return Ok(Some(TaskBlocker::Backend));
            }
            if task.selection().is_none() {
                return Ok(Some(TaskBlocker::Selection));
            }
            if completion.is_some_and(|sample| sample.wanted_complete())
                && !shared.reports.reader_pending(task, Instant::now())
            {
                if reason.is_some() {
                    shared.reports.set(task, None, completion);
                }
                return Ok(None);
            }
            // Reopening clears the file blocker. Probe again before reserving a worker.
            if task.inherited_selection() {
                // A parked file group cannot displace another session.
                if slots.full() {
                    let parked = reason == Some(TaskBlocker::Files);
                    return Ok((!parked).then_some(TaskBlocker::Capacity));
                }
                let root = shared.root()?;
                let base = shared.store.manifest(history, task_id)?;
                // Dispatch still needs its own fresh lease and grant.
                if let Err(cause) = WriteLease::acquire(&*root, base) {
                    let error = ProfileError::from(cause);
                    if Shared::terminal(&error) {
                        return Err(error);
                    }
                    slots.defer(shared, task, TaskBlocker::Files);
                    return Ok(None);
                }
            }
        }
        Creation::Bound(..)
            if task.desired() == Desired::Removed
                && let Some(binding) = task.writers().bindings().next()
                && shared.store.control_snapshot(history, binding)?.retired =>
        {
            // A completed stop is durable even if the first drain failed.
            // Files rechecks every binding while committing the release.
            release(slots, shared, task)?;
            return Ok(None);
        }
        Creation::Bound(..) | Creation::Uncertain(_) => {
            if shared.lock.after_execution_exit(history, owner).is_none()
                && (task.desired() == Desired::Removed
                    || task.checkpoint_serial().is_none()
                    || task.confirmed_selection() != task.latest_selection())
            {
                return Ok(Some(TaskBlocker::ExitProof));
            }
        }
        Creation::Quarantined { .. } => return Ok(Some(TaskBlocker::Frozen)),
        Creation::Dispatching(_) => return Ok(Some(TaskBlocker::ExitProof)),
    }
    if slots.full() {
        return Ok(Some(TaskBlocker::Capacity));
    }
    slots.spawn(shared, task_id)?;
    Ok(None)
}

fn release(slots: &mut Slots, shared: &Shared, task: &Task) -> Result<(), ProfileError> {
    let task_id = task.execution().task;
    let root = shared.root()?;
    match shared.files(&root).release(task_id) {
        Ok(true) => slots.forget(shared, task_id),
        Ok(false) => slots.defer(shared, task, TaskBlocker::Files),
        Err(error) => {
            let cause = ProfileError::from(error);
            if Shared::terminal(&cause) {
                return Err(cause);
            }
            let reason = if cause == ProfileError::Storage(StoreFailure::Full) {
                TaskBlocker::DiskFull
            } else {
                TaskBlocker::Files
            };
            // An uncertain commit may have already removed the task from
            // the recovery scan. Recheck before installing a retry deadline.
            slots.defer(shared, &shared.task(task_id)?, reason);
        }
    }
    Ok(())
}

// All live sessions have joined. Only the independent exit path is allowed
// now. Starting a new writer or restarting a checkpoint would widen custody.
pub(super) fn settle_exits(slots: &mut Slots, shared: &Arc<Shared>) -> Result<(), ProfileError> {
    let history = shared.store.history();
    if reread(shared, || Ok(shared.store.recovery_watermark(history)?))?.is_some() {
        return Ok(());
    }
    let mut after = None;
    loop {
        let tasks = reread(shared, || {
            Ok(shared.store.recovery_page(history, after, PAGE)?)
        })?;
        if tasks.is_empty() {
            return Ok(());
        }
        for task_id in tasks {
            if shared.abandoned.load(Ordering::Acquire) {
                return Err(ProfileError::Closed);
            }
            after = Some(task_id);
            let task = reread(shared, || shared.task(task_id))?;
            if task.is_frozen()
                || task.is_released()
                || !matches!(
                    task.creation(),
                    Creation::Bound(..) | Creation::Uncertain(_)
                )
                || shared
                    .lock
                    .after_execution_exit(history, task.execution())
                    .is_none()
            {
                continue;
            }
            if let Some(binding) = task.writers().bindings().next()
                && reread(shared, || {
                    Ok(shared.store.control_snapshot(history, binding)?)
                })?
                .retired
            {
                continue;
            }
            // Join each reservation even if the next page cannot be read.
            slots.spawn(shared, task_id)?;
            slots.join(shared)?;
        }
    }
}
