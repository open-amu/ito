//! A slow recheck must not consume the caller's chance to open a
//! reader. Only the session can start the second thirty-second wait.

mod wait;
use crate::{FileId, Task, TaskId, session::Hold};
use ito_domain::{ControlVersion, Creation, Desired, SelectionStatus};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
    time::Instant,
};
use wait::{ReaderWait, Stage};

/// Playback coalesces one request per task and intent. A new intent
/// invalidates it. Opening the reader transfers protection to its lease.
/// A worker exit cancels its wait, and release forgets even a queued one.
#[derive(Default)]
pub(crate) struct Demand {
    requests: Mutex<BTreeMap<u64, ReaderWait>>,
    #[cfg(test)]
    clock: Mutex<Option<Instant>>,
}

impl Demand {
    pub(crate) fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(now) = *self.clock.lock().expect("playback clock") {
            return now;
        }
        Instant::now()
    }

    #[cfg(test)]
    pub(crate) fn set_time(&self, now: Instant) {
        *self.clock.lock().expect("playback clock") = Some(now);
    }

    #[cfg(test)]
    pub(crate) fn request_reader(&self, task: &Task, now: Instant) -> bool {
        self.queue(task, now, None, None)
    }

    pub(super) fn queue(
        &self,
        task: &Task,
        now: Instant,
        priority: Option<FileId>,
        mut hold: Option<&mut Arc<()>>,
    ) -> bool {
        let mut requests = self.requests.lock().unwrap_or_else(PoisonError::into_inner);
        let key = task.execution().task.get();
        let intent = task.control_version();
        if let Some(wait) = requests.get_mut(&key)
            && wait.intent == intent
            && wait.stage.pending(now)
            && wait.join(hold.as_deref_mut())
        {
            // A new selection of what to watch supersedes the preferred
            // member without extending the existing wait or lease.
            wait.priority = priority.or(wait.priority);
            return false;
        }
        requests.insert(
            key,
            ReaderWait {
                intent,
                priority,
                stage: Stage::Queued(now),
                renewal: hold.map(|call| Arc::downgrade(call)),
            },
        );
        true
    }

    // Grant the wait with the slot, before loading metainfo and starting
    // the driver. A parked task has neither an active hold nor a writer.
    pub(crate) fn admitted(&self, task: &Task) -> bool {
        task.creation() == Creation::Ready && self.serving(task, Hold::default(), false)
    }

    // Only the registered worker observes the transition out of recheck.
    // A later turn of the same writer must never extend a ready deadline.
    pub(crate) fn serving(&self, task: &Task, hold: Hold, pending_control: bool) -> bool {
        let mut requests = self.requests.lock().unwrap_or_else(PoisonError::into_inner);
        let key = task.execution().task.get();
        let Some(wait) = requests.get_mut(&key) else {
            return false;
        };
        if wait.intent.get() > task.control_version().get() {
            return false;
        }
        let now = self.now();
        // Keep a request for a verified file in a paused selection only until
        // this writer retires. It cannot serve live reads while paused.
        if task.desired() == Desired::Paused
            && (wait.priority.is_some()
                || task
                    .completion()
                    .is_some_and(ito_domain::Completion::wanted_complete))
            && wait.pending(task.control_version(), now)
        {
            return false;
        }
        // A scan that cannot proceed, or files that would otherwise
        // yield even without a completion, cannot serve this request.
        if !wait.pending(task.control_version(), now)
            || task.desired() != Desired::Run
            || task.is_released()
            || task.is_frozen()
            || task.selection().is_none()
            || hold.idle(task, None)
        {
            requests.remove(&key);
            return false;
        }
        if matches!(wait.stage, Stage::Ready(_)) {
            return true;
        }
        wait.stage = if matches!(task.creation(), Creation::Bound(..))
            && matches!(task.selection(), Some(SelectionStatus::Confirmed(_)))
            && !task.rechecking()
            && !task.writers().all_paused()
            && !pending_control
        {
            Stage::Ready(now)
        } else {
            Stage::Checking
        };
        true
    }

    // Retirement can publish the successor before this worker drains.
    // Preserve a new request queued for the successor in that interval.
    pub(crate) fn session_ended(&self, task: TaskId) {
        let mut requests = self.requests.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(ReaderWait {
            stage: Stage::Checking | Stage::Ready(_),
            ..
        }) = requests.get(&task.get())
        {
            requests.remove(&task.get());
        }
    }

    pub(crate) fn reader_pending(&self, task: &Task, now: Instant) -> bool {
        !task.is_released() && self.pending(task.execution().task, task.control_version(), now)
    }

    pub(crate) fn priority(&self, task: &Task) -> Option<FileId> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&task.execution().task.get())
            .filter(|wait| wait.pending(task.control_version(), self.now()))
            .and_then(|wait| wait.priority)
    }

    pub(crate) fn waiting_for_writer(&self, task: &Task, now: Instant) -> bool {
        // Even an automatic scan without a reader request seals before
        // the physical resume. Neither interval represents a stale plan.
        task.desired() == Desired::Run
            && !task.is_frozen()
            && (task.rechecking()
                || task.writers().all_paused()
                || (self.reader_pending(task, now)
                    && !matches!(task.selection(), Some(SelectionStatus::Confirmed(_)))))
    }

    pub(crate) fn pending(
        &self,
        task: TaskId,
        control_version: ControlVersion,
        now: Instant,
    ) -> bool {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&task.get())
            .is_some_and(|wait| wait.pending(control_version, now))
    }

    pub(crate) fn reader_opened(
        &self,
        task: TaskId,
        control_version: ControlVersion,
        file: FileId,
    ) {
        let mut requests = self.requests.lock().unwrap_or_else(PoisonError::into_inner);
        if requests.get(&task.get()).is_some_and(|wait| {
            wait.intent == control_version
                && wait.priority.is_none_or(|requested| requested == file)
        }) {
            requests.remove(&task.get());
        }
    }

    pub(crate) fn forget(&self, task: TaskId) {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&task.get());
    }
}
