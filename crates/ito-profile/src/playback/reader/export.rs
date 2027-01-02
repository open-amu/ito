//! Export follows one completed member under one physical source. A repair
//! can retain the control version while replacing the binding or execution.

use super::super::{
    FileId, PlaybackReader, ProfileClient, ProfileError, ReadStatus, ReaderFile, StoreFailure,
    TaskId,
};
use ito_engine::playback::{WINDOW_BYTES, WINDOW_PIECES};
use ito_ports::playback::{PlaybackGrant, PlaybackStore};
use std::time::Instant;

impl ProfileClient {
    pub(crate) fn export_reader(
        &self,
        task: TaskId,
        file: FileId,
    ) -> Result<(PlaybackReader, PlaybackGrant), ProfileError> {
        let deadline = Instant::now()
            .checked_add(self.shared.wait_budget)
            .ok_or(StoreFailure::OutOfRange)?;
        let mut original = None;
        self.shared.call_until(deadline, || {
            let grant = match original {
                Some(grant) => grant,
                None => *original.insert(self.finished_file(task, file)?),
            };
            let file = ReaderFile::Export(grant);
            let (group, lease) = self.acquire(task, file, deadline, None)?;
            let reader = PlaybackReader::new(&self.shared, group, file, lease);
            Ok((reader, grant))
        })
    }

    // Use the same picker sample and checkpoint fallback as the file list.
    // Neither an absolute spelling nor a byte count grants read authority.
    pub(in crate::playback) fn covered_file(
        &self,
        current: &crate::Task,
        file: FileId,
    ) -> Result<bool, ProfileError> {
        let task = current.execution().task;
        let observe = self.shared.parking.observe(task);
        let root = self.shared.output(task)?.root;
        let listing = self
            .shared
            .files(&root)
            .file_listing(self.scope, task)?
            .ok_or(ProfileError::Missing)?;
        if listing.task != *current {
            return Err(StoreFailure::Busy.into());
        }
        let length = listing
            .files
            .iter()
            .find(|entry| entry.file_id == file)
            .ok_or(ProfileError::ReaderClosed)?
            .bytes;
        let selected = observe(current)
            .file_progress(current)
            .unwrap_or(listing.selected);
        let verified = selected
            .iter()
            .find(|entry| entry.file_id == file)
            .ok_or(ProfileError::ReaderClosed)?
            .verified_bytes;
        Ok(verified == Some(length))
    }

    fn finished_file(&self, task: TaskId, file: FileId) -> Result<PlaybackGrant, ProfileError> {
        let current = self.task(task)?;
        let selection = current.selection().ok_or(ProfileError::ReaderClosed)?.key();
        if current.is_released()
            || current.recheck_requested()
            || (current.rechecking() && current.direct_playback().is_none())
            || !self.covered_file(&current, file)?
        {
            return Err(ProfileError::ReaderClosed);
        }
        let grant = self
            .shared
            .store
            .playback_grant(self.scope, task, selection, file)
            .map_err(export_error)?;
        if grant.execution() != current.execution()
            || grant.control_version != current.control_version()
        {
            return Err(ProfileError::ReaderClosed);
        }
        Ok(grant)
    }

    pub(in crate::playback) fn check_export(
        &self,
        grant: PlaybackGrant,
    ) -> Result<(), ProfileError> {
        self.shared
            .store
            .recheck_playback(self.scope, grant)
            .map_err(export_error)
    }
}

fn export_error(error: StoreFailure) -> ProfileError {
    match error {
        StoreFailure::StalePlan => ProfileError::ReaderClosed,
        error => error.into(),
    }
}

impl PlaybackReader {
    pub(crate) fn read_export(
        &self,
        grant: PlaybackGrant,
        offset: u64,
        buffer: &mut [u8],
    ) -> Result<usize, ProfileError> {
        let shared = self.shared.upgrade().ok_or(ProfileError::Closed)?;
        self.check_reply(&shared)?;
        if self.file != ReaderFile::Export(grant) {
            return Err(ProfileError::ReaderClosed);
        }
        let file = grant.file;
        let remaining = file
            .length()
            .checked_sub(offset)
            .ok_or(StoreFailure::OutOfRange)?;
        if remaining == 0 {
            let _call = self.begin_read()?;
            let deadline = Instant::now()
                .checked_add(shared.wait_budget)
                .ok_or(StoreFailure::OutOfRange)?;
            return shared.call_until(deadline, || {
                if file.length() == 0 {
                    // No seek will audit an empty file. Reacquiring its exact
                    // lease audits the original member before reporting EOF.
                    self.renew(&shared, deadline)?;
                } else {
                    shared
                        .store
                        .recheck_playback(self.group().scope, grant)
                        .map_err(export_error)?;
                }
                self.check_reply(&shared)?;
                Ok(0)
            });
        }
        let start = file
            .offset()
            .checked_add(offset)
            .ok_or(StoreFailure::OutOfRange)?;
        let width = file.piece_length();
        let span = width
            .checked_mul(WINDOW_PIECES)
            .and_then(|bytes| bytes.checked_sub(start % width))
            .ok_or(StoreFailure::OutOfRange)?;
        let size = buffer
            .len()
            .min(remaining.min(WINDOW_BYTES).min(span) as usize);
        if size == 0 {
            return Err(StoreFailure::OutOfRange.into());
        }
        let offset = i64::try_from(offset).map_err(|_| StoreFailure::OutOfRange)?;
        match self.read_at(offset, &mut buffer[..size], shared.wait_budget)? {
            ReadStatus::Ready => Ok(size),
            ReadStatus::TimedOut => Err(StoreFailure::Busy.into()),
        }
    }
}
