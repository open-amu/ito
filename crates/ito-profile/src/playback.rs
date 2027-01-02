//! One task owns at most one playback worker across writer handoffs.
//! Never hold the registration lock while waiting for a read or a thread.

mod demand;
mod direct;
pub(crate) use demand::Demand;
mod open;
mod reader;
mod retirement;
mod sharing;
#[cfg(test)]
pub(crate) mod tests;
mod wake;
mod worker;

use crate::{Driver, ProfileClient, ProfileError, Shared};
use ito_domain::{ControlVersion, FileId, SelectionKey, TaskId};
use ito_ports::{acceptance::Scope, store::StoreFailure};
pub use reader::{PlaybackReader, ReadStatus};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
    thread::JoinHandle,
};
use wake::PlaybackWake;

#[derive(Clone, Copy, Eq, PartialEq)]
struct Group {
    task: TaskId,
    scope: Scope,
    selection: SelectionKey,
    control_version: ControlVersion,
    direct: bool,
}

// Playback may renew the same file under a new writer. An export can
// renew only under its exact original grant, even after a repair.
#[derive(Clone, Copy, Eq, PartialEq)]
enum ReaderFile {
    Playback(FileId),
    Export(ito_ports::playback::PlaybackGrant),
}

impl ReaderFile {
    fn file_id(self) -> FileId {
        match self {
            Self::Playback(file) => file,
            Self::Export(grant) => grant.file.file_id(),
        }
    }
}

struct PlaybackWorker {
    group: Group,
    wake: Arc<PlaybackWake>,
    join: JoinHandle<Result<(), ProfileError>>,
}

struct PlaybackRegistration {
    driver: Option<Arc<Driver>>,
    inhibiting: bool,
    worker: WorkerSlot,
}

enum WorkerSlot {
    Idle,
    Active(PlaybackWorker),
    Stopping,
    Failed,
}

#[cfg(test)]
#[derive(Default)]
struct RecheckHooks {
    after_hash: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    after_sweep: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

/// One registration per live session or direct group. The session joins its worker
/// before reclaiming the driver. Up to eight additional direct groups
/// can serve without a session. Profile shutdown wakes all workers and the
/// coordinator joins direct owners, including cancelled opens and failures.
#[derive(Default)]
pub(crate) struct Readers(
    Mutex<BTreeMap<u64, PlaybackRegistration>>,
    #[cfg(test)] RecheckHooks,
);

impl Readers {
    pub(crate) fn has_sessions(&self) -> bool {
        let sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        sessions.values().any(|entry| entry.driver.is_some())
    }

    pub(crate) fn idle(&self, task: TaskId) -> bool {
        let sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match sessions.get(&task.get()).map(|session| &session.worker) {
            Some(WorkerSlot::Idle) => true,
            Some(WorkerSlot::Active(worker)) => worker.join.is_finished(),
            Some(WorkerSlot::Stopping | WorkerSlot::Failed) | None => false,
        }
    }

    pub(crate) fn register(&self, task: TaskId, driver: Arc<Driver>) -> Result<(), ProfileError> {
        let mut sessions = self.0.lock().map_err(|_| ProfileError::Thread)?;
        if sessions
            .get(&task.get())
            .is_some_and(|entry| entry.driver.is_some())
        {
            return Err(StoreFailure::Busy.into());
        }
        // A queued download has won a real slot. Reserve its registration
        // before waking readers so they cannot race us to a new read group.
        // No writer can dispatch until the old pins have been released.
        let previous = sessions.insert(
            task.get(),
            PlaybackRegistration {
                driver: Some(driver),
                inhibiting: false,
                worker: WorkerSlot::Idle,
            },
        );
        drop(sessions);
        if let Some(previous) = previous {
            if let WorkerSlot::Active(worker) = &previous.worker {
                worker.wake.finish(StoreFailure::Busy);
            }
            previous.worker.retire()?;
        }
        Ok(())
    }

    pub(crate) fn notify(&self, task: TaskId) {
        let sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(WorkerSlot::Active(worker)) =
            sessions.get(&task.get()).map(|session| &session.worker)
        {
            worker.wake.notify();
        }
    }

    pub(crate) fn close(&self) {
        let sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        for session in sessions.values() {
            if let WorkerSlot::Active(worker) = &session.worker {
                worker.wake.close();
            }
        }
    }

    pub(crate) fn stop(&self, task: TaskId) -> Result<(), ProfileError> {
        let mut sessions = self.0.lock().map_err(|_| ProfileError::Thread)?;
        let Some(session) = sessions.get_mut(&task.get()) else {
            return Ok(());
        };
        // A successor can already be reading when its predecessor finishes
        // closing the driver for the second time.
        if session.driver.is_none() {
            return Ok(());
        }
        if session.inhibiting || matches!(session.worker, WorkerSlot::Stopping) {
            return Err(StoreFailure::Busy.into());
        }
        // Keep the task registered until the old worker has released its
        // driver and guards. Do not hold this lock through the join.
        let worker = std::mem::replace(&mut session.worker, WorkerSlot::Stopping);
        drop(sessions);
        let result = worker.retire();
        let retired = self
            .0
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .remove(&task.get());
        drop(retired);
        // No reader will reopen on this registration. Playback::close
        // clears the leases before cancelling native requests. The same
        // driver still owns any outstanding cancellations through drain.
        result
    }
}
