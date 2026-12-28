//! Admission and live observations share a single handoff. A newer
//! command invalidates the old one except when a worker was lost.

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

// The two preceding retirements suffice to detect a third in a rolling
// minute. Elapsed time alone never unblocks a suspended task.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct DamageWindow([Option<Instant>; 2]);

impl DamageWindow {
    fn record(&mut self, now: Instant) -> Report {
        let [first, last] = self.0;
        self.0 = [last, Some(now)];
        if first.is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(60)) {
            Report::Waiting(Parked::Damaged)
        } else {
            let repeated =
                last.is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(60));
            Report::Waiting(Parked::Recheck {
                since: now,
                delay: Duration::from_secs(if repeated { 2 } else { 1 }),
            })
        }
    }
}

enum Entry {
    LostWorker,
    Intent {
        control_version: ControlVersion,
        report: Report,
        damage: DamageWindow,
    },
}

/// Keep one row per observed task until release. A worker panic
/// strands its registration through every command until process exit.
#[derive(Default)]
pub(crate) struct Parking(Mutex<BTreeMap<u64, Entry>>);

impl Parking {
    pub(super) fn lost_worker(&self, task_id: TaskId) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(task_id.get(), Entry::LostWorker);
    }

    pub(crate) fn forget(&self, task: TaskId) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&task.get());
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
        let (prior, mut damage) = match entries.get(&key) {
            Some(Entry::LostWorker) => return,
            Some(Entry::Intent {
                control_version: previous,
                report,
                damage,
            }) if *previous == control_version => {
                if matches!(report, Report::Waiting(Parked::Damaged)) {
                    return;
                }
                (Some(report), *damage)
            }
            Some(Entry::Intent { .. }) | None => (None, DamageWindow::default()),
        };
        let report = next(&mut damage);
        if task.inherited_selection()
            && prior.is_some_and(Report::files)
            && report == Report::Waiting(Parked::Retry)
        {
            return;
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
