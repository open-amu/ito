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
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Parked {
    Capacity,
    Retry,
    Files,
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

    pub(super) fn refused(&self, task: &Task) -> bool {
        matches!(self, Self::Live(Hold::Normal(Local::Metainfo), ..))
            || (self.files() && task.selection().is_none())
    }
}

enum Entry {
    LostWorker,
    Intent {
        control_version: ControlVersion,
        report: Report,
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
        if task.is_released() {
            return self.forget(task.execution().task);
        }
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let key = task.execution().task.get();
        let control_version = task.control_version();
        match entries.get(&key) {
            Some(Entry::LostWorker) => return,
            Some(Entry::Intent {
                control_version: prior,
                report: previous,
            }) if *prior == control_version => {
                if task.inherited_selection()
                    && previous.files()
                    && report == Report::Waiting(Parked::Retry)
                {
                    return;
                }
            }
            Some(Entry::Intent { .. }) | None => {}
        }
        entries.insert(
            key,
            Entry::Intent {
                control_version,
                report,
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
            }) if *control_version == task.control_version() => report.clone(),
            Some(Entry::Intent { .. }) | None => Report::Idle,
        }
    }
}
