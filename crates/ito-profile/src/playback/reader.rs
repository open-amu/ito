//! The application keeps its own buffer. Only a complete, still authorized
//! worker reply can modify it, even if a timed-out call finishes late.

mod delivery;

use super::{PlaybackWake, ProfileError, Shared, StoreFailure};
use ito_runtime::playback::PlaybackBuffer;
use std::{
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender, TrySendError},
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

type Reply = Result<Option<PlaybackBuffer>, ProfileError>;
pub(super) type ReadReply = SyncSender<Reply>;

pub(super) struct ReadRequest {
    pub(super) offset: i64,
    pub(super) length: i64,
    pub(super) deadline: Instant,
    pub(super) reply: Arc<ReadReply>,
    pub(super) cancelled: Arc<AtomicBool>,
}

// Only the worker owns the reply sender. An interrupt must not prevent
// disconnection when the worker revokes an expired lease or exits.
struct Requests {
    sender: SyncSender<ReadRequest>,
    waiting: Weak<ReadReply>,
}

// Keep admission closed through authorization and delivery, even after
// the worker has dropped its sender. No lock spans either operation.
struct ReadCall<'a>(&'a AtomicBool);

impl Drop for ReadCall<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// One file lease with one request slot and one charged reply at a time.
/// Cancel or drop to wake a waiting caller. The task worker releases
/// this reader's physical guard asynchronously. Other readers keep theirs.
///
/// ```
/// use ito_profile::PlaybackReader;
/// fn release(reader: PlaybackReader) { drop(reader); }
/// ```
///
/// ```compile_fail
/// use ito_profile::PlaybackReader;
/// fn detach(reader: PlaybackReader) { drop(reader.requests); }
/// ```
#[must_use]
pub struct PlaybackReader {
    shared: Weak<Shared>,
    wake: Arc<PlaybackWake>,
    reading: AtomicBool,
    cancelled: Arc<AtomicBool>,
    requests: Mutex<Option<Requests>>,
}

impl PlaybackReader {
    pub(super) fn new(
        shared: &Arc<Shared>,
        wake: &Arc<PlaybackWake>,
        requests: SyncSender<ReadRequest>,
    ) -> Self {
        Self {
            shared: Arc::downgrade(shared),
            wake: Arc::clone(wake),
            reading: AtomicBool::new(false),
            cancelled: Arc::default(),
            requests: Mutex::new(Some(Requests {
                sender: requests,
                waiting: Weak::new(),
            })),
        }
    }

    /// Read one whole file-local range, at most 8 MiB and 1,024 pieces.
    /// The timeout bounds the wait for a worker reply. A late reply cannot
    /// reach another call. Retry `Busy` after a concurrent read returns.
    /// `Cancelled` ends this reader, `Closed` ends the profile. After
    /// `ReaderClosed` (expiry or a change of intent), refresh the task
    /// before reopening.
    pub fn read_at(
        &self,
        offset: i64,
        output: &mut [u8],
        timeout: Duration,
    ) -> Result<ReadStatus, ProfileError> {
        let shared = self.shared.upgrade().ok_or(ProfileError::Closed)?;
        shared.check_admission()?;
        if self.reading.swap(true, Ordering::Acquire) {
            return Err(StoreFailure::Busy.into());
        }
        let _call = ReadCall(&self.reading);
        shared.ensure_open()?;
        let mut slot = self.requests.lock().map_err(|_| ProfileError::Thread)?;
        let requests = slot.as_mut().ok_or(ProfileError::Cancelled)?;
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
        let reply = Arc::new(reply);
        let interrupt = Arc::downgrade(&reply);
        match requests.sender.try_send(ReadRequest {
            offset,
            length,
            deadline,
            reply,
            cancelled: Arc::clone(&self.cancelled),
        }) {
            Ok(()) => requests.waiting = interrupt.clone(),
            Err(TrySendError::Full(_)) => return Err(StoreFailure::Busy.into()),
            Err(TrySendError::Disconnected(_)) => {
                drop(slot);
                shared.ensure_open()?;
                return Err(ProfileError::ReaderClosed);
            }
        }
        drop(slot);
        self.wake.read(interrupt);
        self.receive(&shared, result, deadline, output)
    }

    /// Permanently withdraw only this reader. Safe to repeat from another
    /// thread. Wake a caller waiting for a reply and return immediately.
    /// A queued or running database check must finish even if the disk stalls.
    /// The cancelled read leaves the buffer intact. A copy already in progress
    /// completes normally. The worker releases the lease asynchronously.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        let requests = self
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(requests) = requests {
            drop(requests.sender);
            if let Some(reply) = requests.waiting.upgrade() {
                let _ = reply.try_send(Err(ProfileError::Cancelled));
            }
            self.wake.notify();
        }
    }
}

impl Drop for PlaybackReader {
    fn drop(&mut self) {
        self.cancel();
    }
}
