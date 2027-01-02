//! A direct audit and an application reader share one worker per task.
//! Both reserve capacity before spawning or attaching to the group.

use super::{
    Group, PlaybackReader, PlaybackWake, PlaybackWorker, ProfileError, Readers, Shared,
    StoreFailure, WorkerSlot, run, wake,
};
use crate::playback::ReaderFile;
use ito_domain::Task;
use ito_ports::acceptance::Scope;
use std::{
    sync::{Arc, atomic::Ordering},
    thread,
};

impl Readers {
    pub(in crate::playback) fn enqueue(
        &self,
        shared: &Arc<Shared>,
        group: Group,
        file: ReaderFile,
        deadline: std::time::Instant,
        reader: Option<&PlaybackReader>,
    ) -> Result<wake::OpenReply, ProfileError> {
        self.submit(shared, group, |wake| wake.open(file, deadline, reader))
    }

    pub(crate) fn start_recheck(
        &self,
        shared: &Arc<Shared>,
        scope: Scope,
        task: &Task,
    ) -> Result<(), ProfileError> {
        if !task.recheck_requested() {
            return Err(StoreFailure::StalePlan.into());
        }
        let group = Group {
            task: task.execution().task,
            scope,
            selection: task.direct_playback().ok_or(StoreFailure::StalePlan)?,
            control_version: task.control_version(),
            direct: true,
        };
        self.submit(shared, group, |wake| wake.request_recheck())
    }

    fn submit<T>(
        &self,
        shared: &Arc<Shared>,
        group: Group,
        submit: impl FnOnce(&Arc<PlaybackWake>) -> Result<T, ProfileError>,
    ) -> Result<T, ProfileError> {
        let mut sessions = self.0.lock().map_err(|_| ProfileError::Thread)?;
        if shared.closing.load(Ordering::Acquire) {
            return Err(ProfileError::Closed);
        }
        if group.direct {
            Self::admit_direct(&mut sessions, group.task)?;
        }
        let session = sessions
            .get_mut(&group.task.get())
            .ok_or(StoreFailure::Busy)?;
        if session.driver.is_none() != group.direct {
            return Err(StoreFailure::Busy.into());
        }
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
                submit(&worker.wake)?
            }
            WorkerSlot::Idle => {
                let wake = Arc::new(PlaybackWake::default());
                let waiter = submit(&wake)?;
                let owner = Arc::clone(shared);
                let driver = session.driver.clone();
                let signal = Arc::clone(&wake);
                let join = thread::Builder::new()
                    .name("ito-playback".into())
                    .spawn(move || run(owner, driver, group, signal))
                    .map_err(|_| ProfileError::Thread)?;
                session.worker = WorkerSlot::Active(PlaybackWorker { group, wake, join });
                waiter
            }
        };
        Ok(result)
    }
}
