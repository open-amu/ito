//! Completed tasks retain their claims while parked. A failed file drain
//! delays only the affected task unless the whole profile has lost authority.

mod inherited;
#[cfg(test)]
mod tests;

use super::{
    Arc, Instant, Ordering, PAGE, Parked, ProfileError, Report, Shared, Slots, StoreFailure, Task,
};
use crate::{reading::reread, shared::RegistrationPath};
use ito_domain::{Creation, Desired};
use ito_ports::{
    control::ControlStore,
    delivery::DeliverySnapshot,
    recovery::RecoveryStore,
    sources::{MetainfoStatus, MetainfoStore},
};

pub(super) fn assign(
    slots: &mut Slots,
    shared: &Arc<Shared>,
    snapshot: &DeliverySnapshot,
) -> Result<Option<Parked>, ProfileError> {
    let task = &snapshot.task;
    let task_id = task.execution().task;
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
        return Ok(Some(Parked::Survey));
    }
    if task.is_frozen() {
        return Ok(Some(Parked::Frozen));
    }
    let complete = task.creation() == Creation::Ready
        && task
            .completion()
            .is_some_and(ito_domain::Completion::wanted_complete);
    let reader_only = complete && !snapshot.sharing_due;
    match task.creation() {
        Creation::Ready | Creation::Superseded | Creation::Rejected(..) => {
            if task.desired() == Desired::Removed {
                release(slots, shared, task)?;
                return Ok(None);
            }
            // Retirement preserves the control version. Keep a refused
            // choice or failed scan visible until a command or reopen.
            let report = shared.parking.get(task);
            if task.creation() == Creation::Ready && report.refused(task, Instant::now()) {
                return Ok(None);
            }
            // Do not wake the output disk or load metainfo for dormant
            // tasks. A reader or an unfinished sharing goal needs a picker.
            if (complete && task.desired() == Desired::Paused)
                || (reader_only && !shared.demand.reader_pending(task, shared.demand.now()))
            {
                if !report.files() {
                    shared.parking.set(task, Report::Idle);
                }
                return Ok(None);
            }
            if shared.playback.reading_direct(task_id) {
                return Ok(None);
            }
            if matches!(
                shared.store.metainfo_status(history, task_id)?,
                MetainfoStatus::Absent | MetainfoStatus::Legacy
            ) {
                return Ok(Some(Parked::NoMetainfo));
            }
            if task.desired() == Desired::Paused {
                shared.parking.set(task, Report::Idle);
                return Ok(None);
            }
            if task.creation() != Creation::Ready {
                return Ok(Some(Parked::Unavailable));
            }
            if task.selection().is_none() {
                return Ok(Some(Parked::NoSelection));
            }
            // Reopening clears the file blocker. Probe again before reserving a worker.
            if task.inherited_selection() {
                // A parked file group cannot displace another session.
                if slots.full() {
                    let parked = report.files();
                    return Ok((!parked).then_some(Parked::Capacity));
                }
                if !inherited::available(shared, task, report.files())? {
                    slots.defer(shared, task, Parked::Files);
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
        Creation::Bound(..) | Creation::Uncertain(_) => match shared.registration_path(task) {
            RegistrationPath::Skip => return Ok(Some(Parked::ExitRequired)),
            RegistrationPath::SettleExit | RegistrationPath::Driver => {}
        },
        Creation::Quarantined { .. } => return Ok(Some(Parked::Frozen)),
        Creation::Dispatching(_) => return Ok(Some(Parked::ExitRequired)),
    }
    if slots.full() {
        return Ok(Some(Parked::Capacity));
    }
    start(slots, shared, task, reader_only)?;
    Ok(None)
}

fn start(
    slots: &mut Slots,
    shared: &Arc<Shared>,
    task: &Task,
    reader_only: bool,
) -> Result<(), ProfileError> {
    let task_id = task.execution().task;
    // Looking up metainfo or probing the inherited files can outlast
    // the slot wait. Claim that request before starting a costly scan.
    if !shared.demand.admitted(task) && reader_only {
        shared.parking.set(task, Report::Idle);
        return Ok(());
    }
    if let Err(error) = slots.spawn(shared, task_id) {
        shared.demand.session_ended(task_id);
        return Err(error);
    }
    Ok(())
}

fn release(slots: &mut Slots, shared: &Shared, task: &Task) -> Result<(), ProfileError> {
    let task_id = task.execution().task;
    let root = shared.root()?;
    match shared.files(&root).release(task_id) {
        Ok(true) => slots.forget(shared, task_id),
        Ok(false) => slots.defer(shared, task, Parked::Files),
        Err(error) => {
            let cause = ProfileError::from(error);
            if Shared::terminal(&cause) {
                return Err(cause);
            }
            let reason = if matches!(
                cause,
                ProfileError::Storage(StoreFailure::Full | StoreFailure::OutputFull)
            ) {
                Parked::Space
            } else {
                Parked::Files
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
                || shared.registration_path(&task) != RegistrationPath::SettleExit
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
