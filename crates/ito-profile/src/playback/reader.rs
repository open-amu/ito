//! A handle retains the original intent and authorization across idle periods.
//! Only the worker's current lease can authorize a read.

mod delivery;
mod export;
mod requests;
pub(super) use requests::{ReadRequest, Requests};

use super::{Group, PlaybackWake, ProfileError, ReaderFile, Shared, StoreFailure, wake::Interrupt};
use ito_runtime::playback::PlaybackBuffer;
use std::{
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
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

pub(super) struct ReaderLease {
    lease: Arc<Requests>,
    // Only these leases can straddle the seal and its resume command.
    checking: bool,
    waiting: Option<Interrupt>,
    // Share one demand with sibling reads. The caller may still be blocked
    // when cancel returns, so only this cancellable slot owns its reference.
    renewal: Option<Arc<()>>,
}

impl ReaderLease {
    pub(super) fn new(lease: Arc<Requests>, checking: bool) -> Self {
        Self {
            lease,
            checking,
            waiting: None,
            renewal: None,
        }
    }
}

/// One file under one grant and intent. A successful delivery renews the
/// lease for thirty seconds. After idle expiry a read acquires a fresh
/// lease. Cancel or drop to wake a waiting caller. The worker releases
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
    group: Group,
    file: ReaderFile,
    reading: AtomicBool,
    cancelled: Arc<AtomicBool>,
    requests: Mutex<Option<ReaderLease>>,
}

impl PlaybackReader {
    pub(super) fn new(
        shared: &Arc<Shared>,
        group: Group,
        file: ReaderFile,
        lease: ReaderLease,
    ) -> Self {
        Self {
            shared: Arc::downgrade(shared),
            group,
            file,
            reading: AtomicBool::new(false),
            cancelled: Arc::default(),
            requests: Mutex::new(Some(lease)),
        }
    }

    /// Read one whole file-local range, at most 8 MiB and 1,024 pieces.
    /// Lease acquisition and worker replies share the timeout. A queued
    /// database check must finish. A late reply cannot reach another call.
    /// Retry `Busy` after a concurrent read returns. `Cancelled` ends this
    /// reader, `Closed` ends the profile. After `ReaderClosed`, refresh the task.
    pub fn read_at(
        &self,
        offset: i64,
        output: &mut [u8],
        timeout: Duration,
    ) -> Result<ReadStatus, ProfileError> {
        let shared = self.shared.upgrade().ok_or(ProfileError::Closed)?;
        shared.check_admission()?;
        let _call = self.begin_read()?;
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or(StoreFailure::OutOfRange)?;
        let result = shared.call_until(deadline, || {
            let mut lease = self.current(|current| Arc::clone(&current.lease))?;
            if lease.expired()? {
                lease = self.renew(&shared, deadline)?;
            }
            if timeout.is_zero() {
                return Ok(ReadStatus::TimedOut);
            }
            let length = i64::try_from(output.len()).map_err(|_| StoreFailure::OutOfRange)?;
            let (reply, result) = mpsc::sync_channel(1);
            let reply = Arc::new(reply);
            let interrupt = Interrupt::Read(Arc::downgrade(&reply));
            self.waiting(interrupt.clone())?;
            lease.submit(ReadRequest {
                offset,
                length,
                deadline,
                reply,
                cancelled: Arc::clone(&self.cancelled),
            })?;
            lease.wake.read(interrupt);
            self.receive(&shared, &lease, result, deadline, output)
        });
        if result != Ok(ReadStatus::Ready) {
            self.check_reply(&shared)?;
        }
        if matches!(result, Err(ProfileError::Storage(StoreFailure::Busy))) {
            return Ok(ReadStatus::TimedOut);
        }
        result
    }

    pub(super) fn cancellation(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancelled)
    }

    pub(super) fn group(&self) -> Group {
        self.group
    }

    fn current<T>(&self, action: impl FnOnce(&mut ReaderLease) -> T) -> Result<T, ProfileError> {
        let mut slot = self.requests.lock().map_err(|_| ProfileError::Thread)?;
        Ok(action(slot.as_mut().ok_or(ProfileError::Cancelled)?))
    }

    pub(super) fn waiting(&self, interrupt: Interrupt) -> Result<(), ProfileError> {
        self.current(|current| current.waiting = Some(interrupt))
    }

    pub(super) fn queue(
        &self,
        shared: &Shared,
        task: &crate::Task,
        now: Instant,
    ) -> Result<bool, ProfileError> {
        self.current(|current| {
            let hold = current.renewal.get_or_insert_with(Arc::default);
            shared
                .demand
                .queue(task, now, Some(self.file.file_id()), Some(hold))
        })
    }

    /// Permanently withdraw only this reader. Safe to repeat from another
    /// thread. Wake a caller waiting for a reply and return immediately.
    /// A queued or running database check must finish even if the disk stalls.
    /// The cancelled read leaves the buffer intact. A copy already in progress
    /// completes normally. The worker releases the lease asynchronously.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        // Withdraw demand under the same lock that joined it, before even
        // a concurrent second cancel can return or wake the coordinator.
        let current = self
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .map(|current| (current.lease, current.waiting));
        if let Some((lease, waiting)) = current {
            if let Some(reply) = waiting {
                reply.send(ProfileError::Cancelled);
            }
            lease.wake.notify();
            if let Some(shared) = self.shared.upgrade() {
                use ito_ports::watch::WatchStore;
                shared.store.wake();
            }
        }
    }
}

impl Drop for PlaybackReader {
    fn drop(&mut self) {
        self.cancel();
    }
}
