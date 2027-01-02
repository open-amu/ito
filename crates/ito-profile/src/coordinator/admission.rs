//! Completed tasks retain their claims while parked. A failed file drain
//! delays only the affected task unless the whole profile has lost authority.

mod inherited;
mod recheck;
#[cfg(test)]
mod tests;

use super::{
    Admission, Arc, Instant, Parked, ProfileError, Report, Shared, Slots, StoreFailure, Task,
};
use crate::shared::RegistrationPath;
use ito_domain::{Creation, Desired};
use ito_ports::{
    control::ControlStore,
    delivery::DeliverySnapshot,
    sources::{MetainfoStatus, MetainfoStore},
};

pub(super) fn assign(
    slots: &mut Slots,
    shared: &Arc<Shared>,
    snapshot: &DeliverySnapshot,
    pass: Admission<'_>,
) -> Result<Option<Parked>, ProfileError> {
    let task = &snapshot.task;
    let task_id = task.execution().task;
    let history = shared.store.history();
    // Do not hold exclusive custody across an edit, release or a
    // successful commit whose reply was lost.
    if let Some(item) = slots.replacement.as_ref()
        && item.task().execution().task == task_id
        && item.task() != task
    {
        slots.replacement = None;
    }
    if task.is_released() {
        slots.forget(shared, task_id);
        return Ok(None);
    }
    if super::observed(slots.carry_settings(shared, task))?.is_none()
        || slots.retrying(task_id, task.control_version(), Instant::now())
    {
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
    use ito_engine::drive::queue::QueuePosition;
    let mut priority = None;
    match task.creation() {
        Creation::Ready | Creation::Superseded | Creation::Rejected(..) => {
            if task.desired() == Desired::Removed {
                release(slots, shared, task)?;
                return Ok(None);
            }
            // Retirement preserves the control version. Keep a refused
            // choice or failed scan visible until a command or reopen.
            // A stale read cannot replace a damaged suspension with
            // Parked::Retry. Revisit on the next scan like a lost snapshot.
            let Some(report) = super::observed(
                shared
                    .parking
                    .carry_settings(&shared.store, task)
                    .map_err(Into::into),
            )?
            else {
                return Ok(None);
            };
            let displaced = snapshot.displaced.is_some();
            if slots
                .replacement
                .as_ref()
                .is_some_and(|item| item.task() == task)
            {
                let _edit = shared.exclusive(task_id)?;
                recheck::retry(slots, shared, task)?;
                return Ok(None);
            }
            if task.recheck_requested()
                && task.creation() == Creation::Ready
                && task.last_attempt().is_none()
            {
                if task.direct_playback().is_some() && !report.files() {
                    return recheck::direct(shared, task);
                }
                if (report.files() || !matches!(pass, Admission::Rank(_)))
                    && !recheck::ready(slots, shared, task)?
                {
                    return Ok(None);
                }
            }
            if task.creation() == Creation::Ready
                && report.refused(task, Instant::now())
                && !(displaced && report.files())
            {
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
            // A parked completion already has its source. An unfinished
            // download stays in normal queue order during direct reads.
            let reading = shared.playback.reading_direct(task_id);
            if reading && (complete || task.inherited_coverage().is_none()) {
                return Ok(None);
            }
            if matches!(
                shared.store.metainfo_status(history, task_id)?,
                MetainfoStatus::Absent | MetainfoStatus::Legacy
            ) {
                return Ok(Some(Parked::NoMetainfo));
            }
            if task.desired() == Desired::Paused && !task.recheck_requested() {
                shared.parking.set(task, Report::Idle);
                return Ok(None);
            }
            if task.creation() != Creation::Ready {
                return Ok(Some(Parked::Unavailable));
            }
            if task.selection().is_none() && !displaced {
                return Ok(Some(Parked::NoSelection));
            }
            // Reopening clears the file blocker. Probe again before reserving a worker.
            if task.inherited_selection() || displaced {
                // A parked file group cannot displace another session.
                if report.files() || displaced {
                    if slots.full() {
                        return Ok(Some(Parked::Files));
                    }
                    priority = Some(QueuePosition::Probe);
                }
                // The group's read locks exclude this temporary probe.
                // Registration joins that group before dispatch takes
                // exclusive custody and independently audits the pins.
                if !reading
                    && !matches!(pass, Admission::Rank(_))
                    && !slots.full()
                    && !inherited::available(shared, task, report.files(), displaced)?
                {
                    if shared.playback.reading_direct(task_id) {
                        return Ok(None);
                    }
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
            RegistrationPath::Driver | RegistrationPath::SettleExit => {
                priority = Some(QueuePosition::Restart);
            }
        },
        Creation::Quarantined { .. } => return Ok(Some(Parked::Frozen)),
        Creation::Dispatching(_) => return Ok(Some(Parked::ExitRequired)),
    }
    let pressure = match pass {
        Admission::Rank(scan) => {
            let playback = shared.demand.reader_pending(task, shared.demand.now());
            let rank = if priority.is_none() && !playback {
                Some(shared.store.queue_rank(history, task_id)?)
            } else {
                None
            };
            slots
                .queue
                .offer(scan, task, priority, playback, rank, shared.queue_time());
            return Ok(slots.full().then_some(Parked::Capacity));
        }
        Admission::Reserve(waiter) => Some(waiter),
        #[cfg(test)]
        Admission::Direct => None,
    };
    if slots.full() {
        return Ok(Some(Parked::Capacity));
    }
    start(slots, shared, task, reader_only, pressure)?;
    Ok(None)
}

fn start(
    slots: &mut Slots,
    shared: &Arc<Shared>,
    task: &Task,
    reader_only: bool,
    pressure: Option<super::SlotPressure>,
) -> Result<(), ProfileError> {
    let task_id = task.execution().task;
    // Looking up metainfo or probing the inherited files can outlast
    // the slot wait. Claim that request before starting a costly scan.
    if let Some(waiter) = pressure
        && (!waiter.same_intent(task) || !waiter.same_order(shared)?)
    {
        return Ok(());
    }
    let admitted = shared.demand.admitted(task);
    if !admitted && reader_only {
        shared.parking.set(task, Report::Idle);
        return Ok(());
    }
    if !admitted && pressure.is_some_and(super::SlotPressure::needs_reader) {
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
    let root = shared.output(task_id)?.root;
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
