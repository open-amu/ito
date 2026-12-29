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
        self.stopped(task)
    }

    // Delayed retries still serve the reader. Missing metainfo needs the
    // host, but admission must keep checking for a newly supplied copy.
    pub(crate) fn refuses_reader(&self, task: &Task) -> bool {
        self.stopped(task)
            || matches!(
                self,
                Self::LostWorker
                    | Self::Waiting(
                        Parked::NoMetainfo
                            | Parked::ExitRequired
                            | Parked::Failed(ProfileError::Missing)
                    )
            )
    }

    fn stopped(&self, task: &Task) -> bool {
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
