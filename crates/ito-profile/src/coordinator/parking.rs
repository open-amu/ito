//! Admission and live observations share a single handoff. A newer
//! command supersedes earlier rates while verified bytes can still apply.

mod damage;
mod report;
use crate::status::Recent;
use damage::DamageWindow;
pub(crate) use report::{Parked, Report};
#[cfg(test)]
mod tests;
use super::{ProfileError, Task, TaskId};
use crate::session::{Hold, Local, Observation, RouteFact};
use ito_domain::ControlVersion;
use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
    time::Instant,
};

enum Entry {
    LostWorker,
    Intent {
        control_version: ControlVersion,
        revision: ito_domain::Revision,
        report: Report,
        // Allocate recovery history only after a damaged retirement.
        damage: Option<Box<DamageWindow>>,
    },
}

/// Keep one row per observed task until release. A worker panic
/// strands its registration through every command until process exit.
#[derive(Default)]
pub(crate) struct Parking(Mutex<BTreeMap<u64, Entry>>, Mutex<Recent>);

impl Parking {
    // Drop this guard before checking the subscription grant with the store.
    pub(crate) fn recent(&self) -> std::sync::MutexGuard<'_, Recent> {
        self.1.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn lost_worker(&self, task_id: TaskId, latest: Option<&Task>) {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries.insert(task_id.get(), Entry::LostWorker);
        // Final shutdown has no snapshot and already closed subscriptions.
        let mut recent = self.recent();
        if let Some(task) = latest.filter(|task| !task.is_released()) {
            recent.publish(task, Report::LostWorker, Instant::now());
        } else {
            recent.forget(task_id);
        }
    }

    pub(crate) fn forget(&self, task: TaskId) {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries.remove(&task.get());
        self.recent().forget(task);
    }

    pub(crate) fn set(&self, task: &Task, report: Report) {
        self.update(task, |_| report);
    }

    pub(crate) fn damaged(&self, task: &Task, now: Instant) {
        self.update(task, |damage| {
            damage.get_or_insert_with(Box::default).record(now)
        });
    }

    pub(crate) fn sampled(&self, task: &Task, complete: bool, now: Instant) {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(Entry::Intent {
            control_version,
            damage,
            ..
        }) = entries.get_mut(&task.execution().task.get())
            && *control_version == task.control_version()
            && let Some(window) = damage
        {
            window.observe(task.execution().id, complete, now);
            if **window == DamageWindow::Clear {
                *damage = None;
            }
        }
    }

    fn update(&self, task: &Task, next: impl FnOnce(&mut Option<Box<DamageWindow>>) -> Report) {
        if task.is_released() {
            return self.forget(task.execution().task);
        }
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let key = task.execution().task.get();
        let control_version = task.control_version();
        let mut empty = None;
        let previous = entries.get_mut(&key);
        let had_report = previous.is_some();
        // A scan can have read the sealed revision just before a direct
        // worker invalidated it. It cannot restore the old idle status.
        if let Some(Entry::Intent { revision, .. }) = &previous
            && revision.get() > task.revision().get()
        {
            return;
        }
        let (prior, same_revision, damage) = match previous {
            Some(Entry::LostWorker) => return,
            Some(Entry::Intent {
                control_version: previous,
                revision,
                report,
                damage,
            }) if *previous == control_version => {
                if matches!(report, Report::Waiting(Parked::Damaged)) {
                    return;
                }
                (Some(&*report), *revision == task.revision(), damage)
            }
            Some(Entry::Intent { .. }) | None => (None, false, &mut empty),
        };
        let report = next(damage);
        // A late heartbeat may describe the retiring writer. Keep the
        // successor's delay until it expires, then allow the diagnostic.
        if report == Report::Waiting(Parked::Unavailable)
            && let Some(wait @ Report::Waiting(Parked::Recheck { .. })) = prior
            && wait.refused(task, Instant::now())
        {
            return;
        }
        if task.inherited_selection()
            && prior.is_some_and(Report::files)
            && report == Report::Waiting(Parked::Retry)
        {
            return;
        }
        // A coordinator scan alone must not refill the status buffer.
        if same_revision && prior == Some(&report) {
            return;
        }
        if report != Report::Idle || had_report {
            self.recent().publish(task, report.clone(), Instant::now());
        }
        // Yielding a repaired, completed session must not reset the window.
        if report == Report::Idle && damage.is_none() {
            entries.remove(&key);
            return;
        }
        let damage = damage.take();
        entries.insert(
            key,
            Entry::Intent {
                control_version,
                revision: task.revision(),
                report,
                damage,
            },
        );
    }

    // A task can wait longer than its report survives in Recent. A full
    // list may consult its stable queue entry only for this exact row.
    pub(crate) fn waiting(&self, row: &crate::Projection) -> Option<Parked> {
        let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Entry::Intent {
            control_version,
            revision,
            report: Report::Waiting(cause),
            ..
        } = entries.get(&row.task.get())?
        else {
            return None;
        };
        (!row.released && *revision == row.revision && *control_version == row.control_version)
            .then(|| cause.clone())
    }

    pub(crate) fn get(&self, task: &Task) -> Report {
        self.observe(task.execution().task)(task)
    }

    // Copy only the report before reading the store, never the damage
    // history. Resolve it against the authorized task after the read.
    pub(crate) fn observe(&self, task_id: TaskId) -> impl FnOnce(&Task) -> Report + use<> {
        let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (intent, report) = match entries.get(&task_id.get()) {
            Some(Entry::LostWorker) => (None, Report::LostWorker),
            Some(Entry::Intent {
                control_version,
                report,
                ..
            }) => (Some(*control_version), report.clone()),
            None => (None, Report::Idle),
        };
        move |task| {
            if task.is_released() || task.execution().task != task_id {
                return Report::Idle;
            }
            if intent.is_none_or(|control| control == task.control_version()) {
                return report;
            }
            // A command can commit before the worker sees it. Carry only the
            // current writer's verified bytes through that interval.
            if let Report::Live(_, _, observation) = report
                && let Some(flow) = observation.flow
                && let Some(verified) = flow.verified(task)
            {
                return Report::Retained(verified);
            }
            Report::Idle
        }
    }
}
