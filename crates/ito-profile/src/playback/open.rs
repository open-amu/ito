//! Retirement and reader admission share the same task reservation. Release
//! it as soon as the worker owns the request, before waiting for its reply.

use super::{
    FileId, Group, PlaybackReader, ProfileClient, ProfileError, StoreFailure, TaskId,
    reader::Requests,
};
use ito_domain::{Creation, Desired, SelectionStatus};
use ito_ports::{
    playback::PlaybackStore,
    sources::{MetainfoStatus, MetainfoStore},
    watch::WatchStore,
};
use std::{
    sync::{Arc, mpsc::RecvTimeoutError},
    time::{Duration, Instant},
};

impl ProfileClient {
    /// Open a verified local file or wait for a writer within one timeout.
    /// A sealed completion needs no session. On `Busy`, retry with another
    /// budget. On `StalePlan`, refresh the task and resolve its blocker.
    /// A removed task or deselected file gives `ReaderClosed`. Readers of
    /// this task and caller share piece requests. Cancel or drop when done.
    pub fn open_reader(
        &self,
        task: TaskId,
        file: FileId,
        timeout: Duration,
    ) -> Result<PlaybackReader, ProfileError> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or(StoreFailure::OutOfRange)?;
        let (group, lease) = self
            .shared
            .call_until(deadline, || self.acquire(task, file, deadline, None))?;
        Ok(PlaybackReader::new(&self.shared, group, file, lease))
    }

    pub(super) fn acquire(
        &self,
        task: TaskId,
        file: FileId,
        deadline: Instant,
        renewal: Option<(&PlaybackReader, &mut Arc<()>)>,
    ) -> Result<(Group, Arc<Requests>), ProfileError> {
        let reader = renewal.as_ref().map(|(reader, _)| *reader);
        let shared = &self.shared;
        let edit = shared.exclusive(task)?;
        let current = self.task(task)?;
        if let Some(reader) = reader {
            reader.check_reply(shared)?;
            // A clean handoff can restart selection numbering. Keep the
            // original intent and content and require a new membership check.
            if current.control_version() != reader.group().control_version
                || !current.selection().is_some_and(|choice| {
                    choice.key().manifest_id == reader.group().selection.manifest_id
                })
            {
                return Err(ProfileError::ReaderClosed);
            }
            if Instant::now() >= deadline {
                return Err(StoreFailure::Busy.into());
            }
        }
        if current.desired() == Desired::Removed || current.is_released() {
            return Err(ProfileError::ReaderClosed);
        }
        if matches!(current.creation(), Creation::Rejected(..))
            || current.selection().is_none()
            || current.is_frozen()
            || shared.parking.get(&current).refuses_reader(&current)
        {
            return Err(StoreFailure::StalePlan.into());
        }
        let now = shared.demand.now();
        let direct = if let Some(key) = current.direct_playback()
            && matches!(
                shared.store.metainfo_status(shared.store.history(), task)?,
                MetainfoStatus::Admitted(_) | MetainfoStatus::Supplied(_)
            ) {
            Some(key)
        } else {
            None
        };
        let selection = if let Some(key) = direct {
            key
        } else {
            let complete = current
                .completion()
                .is_some_and(ito_domain::Completion::wanted_complete);
            if current.desired() == Desired::Paused {
                if complete && matches!(current.creation(), Creation::Bound(..)) {
                    if shared.demand.request_reader(&current, now) {
                        shared.store.wake();
                    }
                    return Err(StoreFailure::Busy.into());
                }
                return Err(StoreFailure::StalePlan.into());
            }
            if current.creation() == Creation::Ready || shared.demand.reader_pending(&current, now)
            {
                let queued = match renewal {
                    Some((_, hold)) => shared.demand.queue(&current, now, Some(hold)),
                    None => shared.demand.request_reader(&current, now),
                };
                if queued {
                    shared.store.wake();
                    return Err(StoreFailure::Busy.into());
                }
            }
            if shared.demand.waiting_for_writer(&current, now) {
                return Err(StoreFailure::Busy.into());
            }
            let Some(SelectionStatus::Confirmed(selection)) = current.selection() else {
                return Err(StoreFailure::Busy.into());
            };
            selection
        };
        let group = Group {
            direct: direct.is_some(),
            task,
            scope: self.scope,
            selection,
            control_version: current.control_version(),
        };
        let reply = shared
            .playback
            .enqueue(shared, group, file, deadline, reader)?;
        drop(edit);
        if let Some(reader) = reader {
            reader.waiting(reply.interrupt)?;
        }
        let response = reply
            .result
            .recv_timeout(deadline.saturating_duration_since(Instant::now()));
        shared.ensure_open()?;
        if let Some(reader) = reader {
            reader.check_reply(shared)?;
        }
        let lease = match response {
            Ok(Ok(lease)) => lease,
            // A pending control may still be settling after a resume.
            Ok(Err(ProfileError::Storage(StoreFailure::StalePlan)))
            | Err(RecvTimeoutError::Timeout) => return Err(StoreFailure::Busy.into()),
            Ok(Err(ProfileError::Storage(StoreFailure::Unauthorized))) => {
                // Distinguish a file outside the choice from a revoked scope.
                match shared
                    .store
                    .playback_grant(self.scope, task, selection, file)
                {
                    Err(StoreFailure::Unauthorized) => {
                        self.task(task)?;
                        return Err(ProfileError::ReaderClosed);
                    }
                    Err(error) => return Err(error.into()),
                    Ok(_) => return Err(StoreFailure::Unauthorized.into()),
                }
            }
            Ok(Err(error)) => return Err(error),
            Err(RecvTimeoutError::Disconnected) => return Err(ProfileError::ReaderClosed),
        };
        if self.task(task)?.control_version() != group.control_version {
            return Err(ProfileError::ReaderClosed);
        }
        shared.ensure_open()?;
        if Instant::now() >= deadline {
            return Err(StoreFailure::Busy.into());
        }
        Ok((group, lease))
    }
}
