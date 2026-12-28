//! Retirement and reader admission share the same task reservation. Release
//! it as soon as the worker owns the request, before waiting for its reply.

use super::{FileId, Group, PlaybackReader, ProfileClient, ProfileError, StoreFailure, TaskId};
use ito_domain::{Creation, Desired, SelectionStatus};
use ito_ports::watch::WatchStore;
use std::time::Instant;

impl ProfileClient {
    /// Open a confirmed selected file for up to thirty seconds. Readers of
    /// this task and caller share piece requests. A completed task that gave
    /// up its session requests another slot for thirty seconds and returns
    /// Busy. Retry after selection readback and recheck. Close the reader
    /// before replacing its selection or retiring the task. After
    /// `ReaderClosed`, refresh the task before opening another reader.
    pub fn open_reader(&self, task: TaskId, file: FileId) -> Result<PlaybackReader, ProfileError> {
        let shared = &self.shared;
        shared.ensure_open()?;
        let edit = shared.exclusive(task)?;
        let current = self.task(task)?;
        let now = Instant::now();
        if current.creation() == Creation::Ready
            && current.needs_full_recheck()
            && current.desired() == Desired::Run
            && !current.is_frozen()
            && current.selection().is_some()
            && shared
                .parking
                .get(&current)
                .1
                .is_some_and(ito_domain::Completion::wanted_complete)
            && shared.demand.request_reader(&current, now)
        {
            shared.store.wake();
            return Err(StoreFailure::Busy.into());
        }
        if shared.demand.reader_pending(&current, now)
            && current.desired() == Desired::Run
            && (current.rechecking()
                || current.writers().all_paused()
                || !matches!(current.selection(), Some(SelectionStatus::Confirmed(_))))
        {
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
        let reader = response.map_err(|_| ProfileError::ReaderClosed)??;
        shared.demand.reader_opened(task, group.control_version);
        Ok(reader)
    }
}
