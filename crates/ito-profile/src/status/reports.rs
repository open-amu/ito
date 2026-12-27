//! Keep one observation per live task. Capacity pressure must not erase
//! the completion that let a task give up its writer in the first place.

#[cfg(test)]
mod tests;

use super::{Completion, TaskBlocker, TaskId};
use ito_domain::{ControlVersion, Task};
use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Reports(Mutex<BTreeMap<u64, Report>>);

struct Report {
    control_version: ControlVersion,
    blocker: Option<TaskBlocker>,
    completion: Option<Completion>,
    reader_requested: Option<Instant>,
}

impl Report {
    fn reader_pending(&self, now: Instant) -> bool {
        self.reader_requested
            .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(30))
    }
}

impl Reports {
    pub(crate) fn forget(&self, task: TaskId) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&task.get());
    }

    pub(crate) fn set(
        &self,
        task: &Task,
        blocker: Option<TaskBlocker>,
        completion: Option<Completion>,
    ) {
        if task.is_released() {
            return self.forget(task.execution().task);
        }
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let key = task.execution().task.get();
        let control_version = task.control_version();
        let previous = entries
            .get(&key)
            .filter(|row| row.control_version == control_version);
        let reader_requested = previous.and_then(|row| row.reader_requested);
        let completion = if matches!(blocker, Some(TaskBlocker::Capacity | TaskBlocker::Retry)) {
            completion.or_else(|| previous.and_then(|row| row.completion))
        } else {
            completion
        };
        entries.insert(
            key,
            Report {
                control_version,
                blocker,
                completion,
                reader_requested,
            },
        );
    }

    pub(crate) fn get(&self, task: &Task) -> (Option<TaskBlocker>, Option<Completion>) {
        let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries
            .get(&task.execution().task.get())
            .filter(|row| row.control_version == task.control_version() && !task.is_released())
            .map_or((None, None), |row| (row.blocker, row.completion))
    }

    pub(crate) fn can_yield(&self, task: TaskId, now: Instant) -> bool {
        let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries.get(&task.get()).is_some_and(|row| {
            row.completion.is_some_and(Completion::wanted_complete) && !row.reader_pending(now)
        })
    }

    // One coalesced request can keep a completed session available for one
    // lease interval. Repeated opens during recheck never extend the delay.
    pub(crate) fn request_reader(&self, task: &Task, now: Instant) -> bool {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(row) = entries.get_mut(&task.execution().task.get()) else {
            return false;
        };
        if row.control_version != task.control_version()
            || !row.completion.is_some_and(Completion::wanted_complete)
            || row.reader_pending(now)
        {
            return false;
        }
        row.reader_requested = Some(now);
        true
    }

    pub(crate) fn reader_pending(&self, task: &Task, now: Instant) -> bool {
        let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries
            .get(&task.execution().task.get())
            .filter(|row| row.control_version == task.control_version() && !task.is_released())
            .is_some_and(|row| row.reader_pending(now))
    }

    pub(crate) fn reader_opened(&self, task: TaskId, control_version: ControlVersion) {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(row) = entries.get_mut(&task.get())
            && row.control_version == control_version
        {
            row.reader_requested = None;
        }
    }
}
