//! Retirement and reader admission share the same task reservation. Release
//! it as soon as the worker owns the request, before waiting for its reply.

use super::{FileId, Group, PlaybackReader, ProfileClient, ProfileError, StoreFailure, TaskId};
use ito_domain::{Creation, Desired, SelectionStatus};
use ito_ports::watch::WatchStore;

impl ProfileClient {
    /// Open a confirmed selected file for up to thirty seconds. Readers of
    /// this task and caller share piece requests. A parked completion
    /// requests a slot for thirty seconds. Retry Busy through selection
    /// readback and automatic rechecks. On StalePlan, refresh the task
    /// and resolve its blocker. Once the writer resumes, the caller has a
    /// fresh thirty seconds to open before the session can yield. Cancel
    /// the reader before replacing its selection or retiring the task. After
    /// `ReaderClosed`, refresh the task before opening another reader.
    pub fn open_reader(&self, task: TaskId, file: FileId) -> Result<PlaybackReader, ProfileError> {
        let shared = &self.shared;
        shared.ensure_open()?;
        let edit = shared.exclusive(task)?;
        let current = self.task(task)?;
        if matches!(current.creation(), Creation::Rejected(..))
            || shared.parking.get(&current).refuses_reader(&current)
        {
            return Err(StoreFailure::StalePlan.into());
        }
        let now = shared.demand.now();
        if current.creation() == Creation::Ready
            && current.desired() == Desired::Run
            && !current.is_frozen()
            && current.selection().is_some()
            && current
                .completion()
                .is_some_and(ito_domain::Completion::wanted_complete)
            && shared.demand.request_reader(&current, now)
        {
            shared.store.wake();
            return Err(StoreFailure::Busy.into());
        }
        if shared.demand.waiting_for_writer(&current, now) {
            return Err(StoreFailure::Busy.into());
        }
        let Some(SelectionStatus::Confirmed(selection)) = current.selection() else {
            return Err(StoreFailure::StalePlan.into());
        };
        let group = Group {
            task,
            scope: self.scope,
            selection,
            control_version: current.control_version(),
        };
        let reply = shared.playback.enqueue(shared, group, file)?;
        drop(edit);
        let response = reply.recv();
        shared.ensure_open()?;
        response.map_err(|_| ProfileError::ReaderClosed)?
    }
}
