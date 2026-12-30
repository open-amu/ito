//! A session lends its original driver to at most one playback worker.
//! Never hold the registration lock while waiting for a read or a thread.

mod demand;
pub(crate) use demand::Demand;
mod open;
mod reader;
#[cfg(test)]
mod tests;
mod wake;
mod worker;

use crate::{Driver, ProfileClient, ProfileError, Shared};
use ito_domain::{ControlVersion, FileId, SelectionKey, TaskId};
use ito_ports::{acceptance::Scope, store::StoreFailure};
pub use reader::{PlaybackReader, ReadStatus};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::{Arc, Mutex, PoisonError, atomic::Ordering},
    thread::{self, JoinHandle},
};
use wake::PlaybackWake;

#[derive(Clone, Copy, Eq, PartialEq)]
struct Group {
    task: TaskId,
    scope: Scope,
    selection: SelectionKey,
    control_version: ControlVersion,
}

struct PlaybackWorker {
    group: Group,
    wake: Arc<PlaybackWake>,
    join: JoinHandle<Result<(), ProfileError>>,
}

struct PlaybackRegistration {
    driver: Arc<Driver>,
    worker: WorkerSlot,
}

enum WorkerSlot {
    Idle,
    Active(PlaybackWorker),
    Stopping,
    Failed,
}

impl WorkerSlot {
    // The outer result certifies the join. A normal return, even an
    // operation error, means the worker has given back its physical leases.
    fn join(self) -> Result<Result<(), ProfileError>, ProfileError> {
        match self {
            Self::Idle => Ok(Ok(())),
            Self::Stopping => Err(StoreFailure::Busy.into()),
            Self::Failed => Err(ProfileError::Thread),
            Self::Active(worker) => {
                worker.wake.close();
                worker.join.join().map_err(|_| ProfileError::Thread)
            }
        }
    }

    fn reap(&mut self) -> Result<(), ProfileError> {
        if matches!(self, Self::Active(worker) if worker.join.is_finished()) {
            // A panic must leave this registration unusable even after
            // another client attempts to open a new reader.
            let result = std::mem::replace(self, Self::Failed).join()?;
            *self = Self::Idle;
            return result;
        }
        Ok(())
    }
}

/// One registration per live session. The session joins its optional worker
/// before reclaiming the driver. Profile shutdown wakes every worker first.
#[derive(Default)]
pub(crate) struct Readers(Mutex<BTreeMap<u64, PlaybackRegistration>>);

impl Readers {
    pub(crate) fn has_sessions(&self) -> bool {
        let sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        !sessions.is_empty()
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
        let Entry::Vacant(entry) = sessions.entry(task.get()) else {
            return Err(StoreFailure::Busy.into());
        };
        entry.insert(PlaybackRegistration {
            driver,
            worker: WorkerSlot::Idle,
        });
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
        if matches!(session.worker, WorkerSlot::Stopping) {
            return Err(StoreFailure::Busy.into());
        }
        // Keep the task registered until the old worker has released its
        // driver and guards. Do not hold this lock through the join.
        let worker = std::mem::replace(&mut session.worker, WorkerSlot::Stopping);
        drop(sessions);
        let result = worker.join();
        let retired = self
            .0
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .remove(&task.get());
        drop(retired);
        // No reader will reopen on this registration. Playback::close
        // clears the leases before cancelling native requests. The same
        // driver still owns any outstanding cancellations through drain.
        match result? {
            Err(error) if Shared::terminal(&error) => Err(error),
            Ok(()) | Err(_) => Ok(()),
        }
    }

    fn enqueue(
        &self,
        shared: &Arc<Shared>,
        group: Group,
        file: FileId,
        deadline: std::time::Instant,
        reader: Option<&PlaybackReader>,
    ) -> Result<wake::OpenReply, ProfileError> {
        let mut sessions = self.0.lock().map_err(|_| ProfileError::Thread)?;
        if shared.closing.load(Ordering::Acquire) {
            return Err(ProfileError::Closed);
        }
        let session = sessions
            .get_mut(&group.task.get())
            .ok_or(StoreFailure::Busy)?;
        session.worker.reap()?;
        let result = match &session.worker {
            WorkerSlot::Failed => return Err(ProfileError::Thread),
            WorkerSlot::Stopping => return Err(StoreFailure::Busy.into()),
            WorkerSlot::Active(worker) => {
                if worker.group != group {
                    worker
                        .wake
                        .supersede(worker.group.control_version, group.control_version);
                    return Err(StoreFailure::Busy.into());
                }
                worker.wake.open(file, deadline, reader)?
            }
            WorkerSlot::Idle => {
                let wake = Arc::new(PlaybackWake::default());
                let waiter = wake.open(file, deadline, reader)?;
                let owner = Arc::clone(shared);
                let driver = Arc::clone(&session.driver);
                let signal = Arc::clone(&wake);
                let join = thread::Builder::new()
                    .name("ito-playback".into())
                    .spawn(move || worker::run(owner, driver, group, signal))
                    .map_err(|_| ProfileError::Thread)?;
                session.worker = WorkerSlot::Active(PlaybackWorker { group, wake, join });
                waiter
            }
        };
        Ok(result)
    }
}
