//! A playback request can outlive a slot handoff. Only an open reader
//! or a new intent can end its wait before the lease expires.

use crate::{Task, TaskId};
use ito_domain::ControlVersion;
use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

/// Playback coalesces at most one request per task for thirty seconds.
/// Release drops the entry even when the task never received a session.
#[derive(Default)]
pub(crate) struct Demand(Mutex<BTreeMap<u64, (ControlVersion, Instant)>>);

impl Demand {
    pub(crate) fn request_reader(&self, task: &Task, now: Instant) -> bool {
        let mut requests = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let key = task.execution().task.get();
        if requests
            .get(&key)
            .is_some_and(|&(intent, at)| intent == task.control_version() && pending(now, at))
        {
            return false;
        }
        requests.insert(key, (task.control_version(), now));
        true
    }

    pub(crate) fn reader_pending(&self, task: &Task, now: Instant) -> bool {
        !task.is_released() && self.pending(task.execution().task, task.control_version(), now)
    }

    pub(crate) fn pending(
        &self,
        task: TaskId,
        control_version: ControlVersion,
        now: Instant,
    ) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&task.get())
            .is_some_and(|&(intent, at)| intent == control_version && pending(now, at))
    }

    pub(crate) fn reader_opened(&self, task: TaskId, control_version: ControlVersion) {
        let mut requests = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if requests
            .get(&task.get())
            .is_some_and(|&(intent, _)| intent == control_version)
        {
            requests.remove(&task.get());
        }
    }

    pub(crate) fn forget(&self, task: TaskId) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&task.get());
    }
}

fn pending(now: Instant, at: Instant) -> bool {
    now.saturating_duration_since(at) < Duration::from_secs(30)
}
