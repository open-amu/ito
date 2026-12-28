//! Keep one observation per live task. Capacity pressure must not erase
//! the completion that let a task give up its writer in the first place.

#[cfg(test)]
mod tests;

use super::{Completion, TaskBlocker, TaskId};
use ito_domain::{ControlVersion, Creation, Desired, ExecutionId, SelectionStatus, Task};
use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Reports(Mutex<BTreeMap<u64, Report>>);

enum Report {
    LostWorker,
    Intent(Observation),
}

impl Report {
    fn observation(&self) -> Option<&Observation> {
        match self {
            Self::Intent(row) => Some(row),
            Self::LostWorker => None,
        }
    }
}

struct Observation {
    control_version: ControlVersion,
    blocker: Option<TaskBlocker>,
    completion: Option<Completion>,
    reader_requested: Option<Instant>,
    idle_execution: Option<ExecutionId>,
}

impl Observation {
    fn idle(task: &Task, blocker: Option<TaskBlocker>, completion: Option<Completion>) -> bool {
        if !matches!(task.creation(), Creation::Bound(..))
            || task.is_frozen()
            || matches!(task.selection(), Some(SelectionStatus::Pending(_)))
        {
            return false;
        }
        if task.rechecking() {
            // An active scan also holds its writer paused.
            return blocker == Some(TaskBlocker::MetainfoUnconfirmed)
                && task.desired() != Desired::Removed
                && task.confirmed_selection().is_some()
                && task.writers().all_paused();
        }
        // A refused choice or a writer held on a failed file audit cannot
        // transfer. Retirement still needs the original writer's proof.
        let blocked = task.latest_selection().is_some() && blocker == Some(TaskBlocker::Files);
        match task.desired() {
            Desired::Run => blocked || completion.is_some_and(Completion::wanted_complete),
            Desired::Paused => task.writers().all_paused(),
            Desired::Removed => false,
        }
    }

    fn reader_pending(&self, now: Instant) -> bool {
        self.reader_requested
            .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(30))
    }
}

impl Reports {
    // A panicked session keeps its slot until process exit. A newer
    // command changes the intent but cannot replace the missing worker.
    pub(crate) fn lost_worker(&self, task_id: TaskId) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(task_id.get(), Report::LostWorker);
    }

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
        let previous = match entries.get(&key) {
            Some(Report::LostWorker) => return,
            Some(Report::Intent(row)) => Some(row).filter(|x| x.control_version == control_version),
            None => None,
        };
        let reader_requested = previous.and_then(|row| row.reader_requested);
        // A busy read cannot stand in for a successful file audit.
        let blocker = if task.inherited_selection()
            && blocker == Some(TaskBlocker::Retry)
            && previous.is_some_and(|row| row.blocker == Some(TaskBlocker::Files))
        {
            Some(TaskBlocker::Files)
        } else {
            blocker
        };
        let completion = if matches!(blocker, Some(TaskBlocker::Capacity | TaskBlocker::Retry)) {
            completion.or_else(|| previous.and_then(|row| row.completion))
        } else {
            completion
        };
        entries.insert(
            key,
            Report::Intent(Observation {
                control_version,
                blocker,
                completion,
                reader_requested,
                idle_execution: Observation::idle(task, blocker, completion)
                    .then_some(task.execution().id),
            }),
        );
    }

    pub(crate) fn get(&self, task: &Task) -> (Option<TaskBlocker>, Option<Completion>) {
        if task.is_released() {
            return (None, None);
        }
        let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match entries.get(&task.execution().task.get()) {
            Some(Report::LostWorker) => (Some(TaskBlocker::Worker), None),
            Some(Report::Intent(row)) if row.control_version == task.control_version() => {
                (row.blocker, row.completion)
            }
            Some(Report::Intent(_)) | None => (None, None),
        }
    }

    pub(crate) fn can_yield(&self, task: TaskId, now: Instant) -> bool {
        let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries
            .get(&task.get())
            .and_then(Report::observation)
            .is_some_and(|row| row.idle_execution.is_some() && !row.reader_pending(now))
    }

    // An audit can succeed after the coordinator requests a slot.
    pub(crate) fn can_yield_current(
        &self,
        task: &Task,
        blocker: Option<TaskBlocker>,
        completion: Option<Completion>,
        now: Instant,
    ) -> bool {
        let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries
            .get(&task.execution().task.get())
            .and_then(Report::observation)
            .is_some_and(|row| {
                row.control_version == task.control_version()
                    && row.idle_execution == Some(task.execution().id)
                    && !row.reader_pending(now)
                    && Observation::idle(task, blocker, completion)
            })
    }

    // One coalesced request can keep a completed session available for one
    // lease interval. Repeated opens during recheck never extend the delay.
    pub(crate) fn request_reader(&self, task: &Task, now: Instant) -> bool {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(Report::Intent(row)) = entries.get_mut(&task.execution().task.get()) else {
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
            .and_then(Report::observation)
            .filter(|row| row.control_version == task.control_version() && !task.is_released())
            .is_some_and(|row| row.reader_pending(now))
    }

    pub(crate) fn reader_opened(&self, task: TaskId, control_version: ControlVersion) {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(Report::Intent(row)) = entries.get_mut(&task.get())
            && row.control_version == control_version
        {
            row.reader_requested = None;
        }
    }
}
