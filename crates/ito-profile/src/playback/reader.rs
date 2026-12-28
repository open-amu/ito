//! The application keeps its own buffer. Only a complete, still authorized
//! worker reply can modify it, even if a timed-out call finishes late.

use super::{PlaybackWake, ProfileError, Shared, StoreFailure};
use ito_runtime::{WorkerError, playback::PlaybackBuffer};
use std::{
    sync::{
        Arc, Weak,
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError},
    },
    time::{Duration, Instant},
};

/// Successful playback outcomes. Errors and timeouts leave the entire slice alone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadStatus {
    /// Every requested byte was copied.
    Ready,
    /// No bytes were copied. Another call starts a new window.
    TimedOut,
}

pub(super) struct ReadRequest {
    pub(super) offset: i64,
    pub(super) length: i64,
    pub(super) deadline: Instant,
    pub(super) reply: SyncSender<Result<Option<PlaybackBuffer>, ProfileError>>,
}

/// One file lease with a single pending request and a single charged reply.
/// The per-task worker owns the physical guard. Close waits for its release.
/// Drop signals cancellation without waiting or stopping the download.
///
/// ```
/// use ito_profile::PlaybackReader;
/// fn release(reader: PlaybackReader) { drop(reader); }
/// ```
///
/// ```compile_fail
/// use ito_profile::PlaybackReader;
/// fn detach(reader: &mut PlaybackReader) { reader.requests = None; }
/// ```
#[must_use]
pub struct PlaybackReader {
    shared: Weak<Shared>,
    wake: Arc<PlaybackWake>,
    requests: Option<SyncSender<ReadRequest>>,
    released: Receiver<Result<(), ProfileError>>,
}

impl PlaybackReader {
    pub(super) fn new(
        shared: &Arc<Shared>,
        wake: &Arc<PlaybackWake>,
        requests: SyncSender<ReadRequest>,
        released: Receiver<Result<(), ProfileError>>,
    ) -> Self {
        Self {
            shared: Arc::downgrade(shared),
            wake: Arc::clone(wake),
            requests: Some(requests),
            released,
        }
    }

    /// Read one whole file-local range, at most 8 MiB and 1,024 pieces.
    /// The timeout bounds the wait for a worker reply. A late reply cannot
    /// reach another call. `ReaderClosed` ends this lease after expiry or
    /// a change of intent. Refresh the task before reopening.
    pub fn read_at(
        &mut self,
        offset: i64,
        output: &mut [u8],
        timeout: Duration,
    ) -> Result<ReadStatus, ProfileError> {
        let shared = self.shared.upgrade().ok_or(ProfileError::Closed)?;
        shared.ensure_open()?;
        if self.wake.is_closed() {
            return Err(ProfileError::ReaderClosed);
        }
        if timeout.is_zero() {
            return Ok(ReadStatus::TimedOut);
        }
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or(StoreFailure::OutOfRange)?;
        let length = i64::try_from(output.len()).map_err(|_| StoreFailure::OutOfRange)?;
        let (reply, result) = mpsc::sync_channel(1);
        let sender = self.requests.as_ref().ok_or(ProfileError::ReaderClosed)?;
        match sender.try_send(ReadRequest {
            offset,
            length,
            deadline,
            reply,
        }) {
            Ok(()) => self.wake.notify(),
            Err(TrySendError::Full(_)) => return Err(StoreFailure::Busy.into()),
            Err(TrySendError::Disconnected(_)) => {
                shared.ensure_open()?;
                return Err(ProfileError::ReaderClosed);
            }
        }
        let response = result.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        shared.ensure_open()?;
        if self.wake.is_closed() {
            return Err(ProfileError::ReaderClosed);
        }
        let bytes = match response {
            Ok(Ok(Some(bytes))) => bytes,
            Ok(Ok(None)) | Err(RecvTimeoutError::Timeout) => return Ok(ReadStatus::TimedOut),
            Ok(Err(error)) => return Err(error),
            Err(RecvTimeoutError::Disconnected) => return Err(ProfileError::ReaderClosed),
        };
        match bytes.copy_to(&*shared.store, output) {
            Ok(()) => Ok(ReadStatus::Ready),
            Err(WorkerError::Storage(StoreFailure::RequestExpired)) => Ok(ReadStatus::TimedOut),
            Err(error) => Err(error.into()),
        }
    }

    fn cancel(&mut self) {
        if let Some(sender) = self.requests.take() {
            drop(sender);
            self.wake.notify();
        }
    }

    /// Withdraw this reader's interest and wait for the worker to release
    /// its lease. Other readers and the transfer session remain active.
    pub fn close(mut self) -> Result<(), ProfileError> {
        self.cancel();
        match self.released.recv() {
            Ok(result) => result,
            Err(_) => {
                self.shared
                    .upgrade()
                    .ok_or(ProfileError::Closed)?
                    .ensure_open()?;
                Err(ProfileError::ReaderClosed)
            }
        }
    }
}

impl Drop for PlaybackReader {
    fn drop(&mut self) {
        self.cancel();
    }
}
