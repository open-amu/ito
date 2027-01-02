//! Retirement and reader admission share the same task reservation. Release
//! it as soon as the worker owns the request, before waiting for its reply.

#[cfg(test)]
mod tests;

use super::{
    FileId, Group, PlaybackReader, ProfileClient, ProfileError, ReaderFile, StoreFailure, TaskId,
    reader::ReaderLease,
};
use ito_domain::{Creation, Desired, SelectionStatus};
use ito_ports::{
    playback::PlaybackStore,
    sources::{MetainfoStatus, MetainfoStore},
    watch::WatchStore,
};
use std::{
    sync::mpsc::RecvTimeoutError,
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
        let file = ReaderFile::Playback(file);
        let (group, lease) = self
            .shared
            .call_until(deadline, || self.acquire(task, file, deadline, None))?;
        Ok(PlaybackReader::new(&self.shared, group, file, lease))
    }

    pub(super) fn acquire(
        &self,
        task: TaskId,
        target: ReaderFile,
        deadline: Instant,
        reader: Option<&PlaybackReader>,
    ) -> Result<(Group, ReaderLease), ProfileError> {
        let shared = &self.shared;
        let file = target.file_id();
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
        if let ReaderFile::Export(grant) = target {
            self.check_export(grant)?;
        }
        if matches!(current.creation(), Creation::Rejected(..))
            || current.selection().is_none()
            || current.is_frozen()
            || shared.parking.get(&current).refuses_reader(&current)
        {
            return Err(StoreFailure::StalePlan.into());
        }
        let now = shared.demand.now();
        let direct = if let Some(key) = current.inherited_coverage()
            && matches!(
                shared.store.metainfo_status(shared.store.history(), task)?,
                MetainfoStatus::Admitted(_) | MetainfoStatus::Supplied(_)
            ) {
            // Direct admission must not register pressure for a download
            // slot. For an incomplete choice, check this exact span first.
            match shared.store.playback_grant(self.scope, task, key, file) {
                Ok(_) => Some(key),
                Err(StoreFailure::StalePlan) => None,
                Err(StoreFailure::Unauthorized) => {
                    self.task(task)?;
                    return Err(ProfileError::ReaderClosed);
                }
                Err(error) => return Err(error.into()),
            }
        } else {
            None
        };
        let selection = if let Some(key) = direct {
            key
        } else {
            let complete = current
                .completion()
                .is_some_and(ito_domain::Completion::wanted_complete);
            let paused = current.desired() == Desired::Paused;
            if paused && !matches!(current.creation(), Creation::Bound(..)) {
                return Err(StoreFailure::StalePlan.into());
            }
            // A durable recheck can outlive its writer. Only a registered
            // local picker can prioritize a file or serve an early read.
            // A ready successor still uses the ordinary queue below.
            let checking = current.rechecking()
                && shared
                    .playback
                    .0
                    .lock()
                    .map_err(|_| ProfileError::Thread)?
                    .get(&task.get())
                    .is_some_and(|entry| entry.driver.is_some());
            if matches!(target, ReaderFile::Playback(_))
                && (paused
                    || checking
                    || current.creation() == Creation::Ready
                    || shared.demand.reader_pending(&current, now))
            {
                // Demand can displace a writer before a playback grant exists.
                // Never register it for a file outside the effective choice.
                match shared.store.playback_member(self.scope, &current, file) {
                    Ok(true) => {}
                    Ok(false) => return Err(ProfileError::ReaderClosed),
                    Err(ito_sqlite::StoreError::StalePlan) => return Err(StoreFailure::Busy.into()),
                    Err(error) => return Err(error.into()),
                }
                if paused && !complete && !self.covered_file(&current, file)? {
                    return Err(StoreFailure::StalePlan.into());
                }
                let queued = match reader {
                    Some(reader) => reader.queue(shared, &current, now)?,
                    None => shared.demand.queue(&current, now, Some(file), None),
                };
                if queued {
                    shared.store.wake();
                }
                if queued || paused {
                    return Err(StoreFailure::Busy.into());
                }
            }
            let scanning = checking
                && !current.recheck_requested()
                && matches!(target, ReaderFile::Playback(_));
            if !scanning && shared.demand.waiting_for_writer(&current, now) {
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
            .enqueue(shared, group, target, deadline, reader)?;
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
        if let ReaderFile::Export(grant) = target {
            self.check_export(grant)?;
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
        Ok((
            group,
            ReaderLease::new(lease, !group.direct && current.rechecking()),
        ))
    }
}
