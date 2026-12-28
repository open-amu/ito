//! Admission and live observations share a single handoff. A newer
//! command invalidates the old one except when a worker was lost.

mod damage;
use crate::status::Recent;
use damage::DamageWindow;
#[cfg(test)]
mod tests;
use super::{ProfileError, Task, TaskId};
use crate::session::{Hold, Local, Observation, RouteFact};
use ito_domain::ControlVersion;
use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Parked {
    Capacity,
    Retry,
    Files,
    Recheck { since: Instant, delay: Duration },
    Damaged,
    Space,
    Survey,
    Frozen,
    NoMetainfo,
    NoSelection,
    ExitRequired,
    Unavailable,
    Failed(ProfileError),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum Report {
    #[default]
    Idle,
    Live(Hold, RouteFact, Observation),
    Waiting(Parked),
    LostWorker,
}

impl Report {
    pub(super) fn files(&self) -> bool {
        matches!(
            self,
            Self::Live(Hold::Normal(Local::Files), ..) | Self::Waiting(Parked::Files)
        )
    }

    pub(super) fn refused(&self, task: &Task, now: Instant) -> bool {
        if let Self::Waiting(Parked::Recheck { since, delay }) = self {
            return now.saturating_duration_since(*since) < *delay;
        }
        matches!(
            self,
            Self::Live(Hold::Normal(Local::Metainfo), ..) | Self::Waiting(Parked::Damaged)
        ) || (self.files() && task.selection().is_none())
    }
}

enum Entry {
    LostWorker,
    Intent {
        control_version: ControlVersion,
        revision: ito_domain::Revision,
        report: Report,
        damage: DamageWindow,
    },
}

/// Keep one row per observed task until release. A worker panic
/// strands its registration through every command until process exit.
#[derive(Default)]
pub(crate) struct Parking(Mutex<BTreeMap<u64, Entry>>, Mutex<Recent>);

impl Parking {
    // Only publishers hold the admission lock first. Subscribers copy
    // bounded observations before checking the grant with the store.
    pub(crate) fn recent(&self) -> std::sync::MutexGuard<'_, Recent> {
        self.1.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn lost_worker(&self, task_id: TaskId, latest: Option<&Task>) {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries.insert(task_id.get(), Entry::LostWorker);
        // During final shutdown admission has already closed and there
        // is no snapshot. A live subscriber must see the terminal reason.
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
        self.update(task, |damage| damage.record(now));
    }

    fn update(&self, task: &Task, next: impl FnOnce(&mut DamageWindow) -> Report) {
        if task.is_released() {
            return self.forget(task.execution().task);
        }
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let key = task.execution().task.get();
        let control_version = task.control_version();
        let (prior, same_revision, mut damage) = match entries.get(&key) {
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
                (Some(report), *revision == task.revision(), *damage)
            }
            Some(Entry::Intent { .. }) | None => (None, false, DamageWindow::default()),
        };
        let report = next(&mut damage);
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
        if report != Report::Idle || prior.is_some() {
            self.recent().publish(task, report.clone(), Instant::now());
        }
        // Yielding a repaired, completed session must not reset the window.
        if report == Report::Idle && damage == DamageWindow::default() {
            entries.remove(&key);
            return;
        }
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

    pub(crate) fn get(&self, task: &Task) -> Report {
        if task.is_released() {
            return Report::Idle;
        }
        let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match entries.get(&task.execution().task.get()) {
            Some(Entry::LostWorker) => Report::LostWorker,
            Some(Entry::Intent {
                control_version,
                report,
                ..
            }) if *control_version == task.control_version() => report.clone(),
            Some(Entry::Intent { .. }) | None => Report::Idle,
        }
    }
}
