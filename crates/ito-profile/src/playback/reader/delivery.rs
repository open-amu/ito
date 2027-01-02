//! A worker can finish before cancellation, lease expiry or shutdown.
//! Decide whether to deliver only after the caller receives its own reply.

use super::{PlaybackReader, ProfileError, ReadStatus, Reply, Requests, Shared, StoreFailure};
use crate::ProfileClient;
use ito_runtime::WorkerError;
use std::{
    sync::{
        Arc, PoisonError,
        atomic::Ordering,
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::Instant,
};

// Keep admission closed through authorization and delivery, even after
// the worker has dropped its sender. No lock spans either operation.
pub(super) struct ReadCall<'a>(&'a PlaybackReader);

impl Drop for ReadCall<'_> {
    fn drop(&mut self) {
        if let Some(current) = self
            .0
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            current.renewal = None;
            current.waiting = None;
        }
        self.0.reading.store(false, Ordering::Release);
    }
}

impl PlaybackReader {
    pub(super) fn begin_read(&self) -> Result<ReadCall<'_>, ProfileError> {
        if self.reading.swap(true, Ordering::Acquire) {
            return Err(StoreFailure::Busy.into());
        }
        Ok(ReadCall(self))
    }

    pub(super) fn renew(
        &self,
        shared: &Arc<Shared>,
        deadline: Instant,
    ) -> Result<Arc<Requests>, ProfileError> {
        let client = ProfileClient {
            shared: Arc::clone(shared),
            scope: self.group.scope,
        };
        let (_, next) = client.acquire(self.group.task, self.file, deadline, Some(self))?;
        self.current(|current| {
            current.lease = Arc::clone(&next.lease);
            current.checking = next.checking;
        })?;
        Ok(next.lease)
    }

    // The seal ends early-read authority before the writer has resumed.
    // Expiry discards the old bytes and retries under the original intent.
    fn stale(&self, lease: &Requests) -> ProfileError {
        match self.current(|current| current.checking) {
            Ok(true) => {
                lease.expire();
                StoreFailure::Busy.into()
            }
            Ok(false) => ProfileError::ReaderClosed,
            Err(error) => error,
        }
    }

    pub(super) fn receive(
        &self,
        shared: &Shared,
        lease: &Requests,
        result: Receiver<Reply>,
        deadline: Instant,
        output: &mut [u8],
    ) -> Result<ReadStatus, ProfileError> {
        let response = result.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        #[cfg(test)]
        if let Some(expiry) = lease.wake.before_copy.lock().expect("gate").take() {
            lease.wake.advance_to(expiry);
        }
        self.check_reply(shared)?;
        shared.ensure_open()?;
        if lease.expired()? {
            return Err(StoreFailure::Busy.into());
        }
        let bytes = match response {
            Ok(Ok(Some(bytes))) => bytes,
            Ok(Ok(None)) | Err(RecvTimeoutError::Timeout) => return Ok(ReadStatus::TimedOut),
            Ok(Err(ProfileError::Storage(StoreFailure::StalePlan))) => {
                return Err(self.stale(lease));
            }
            Err(RecvTimeoutError::Disconnected) => return Err(ProfileError::ReaderClosed),
            Ok(Err(error)) => return Err(error),
        };
        #[cfg(test)]
        if let Some(close) = lease
            .wake
            .before_delivery
            .lock()
            .expect("delivery gate")
            .take()
        {
            close();
        }
        match bytes.copy_to_unless_cancelled(
            &*shared.store,
            output,
            &self.cancelled,
            &shared.closing,
        ) {
            Ok(true) => Ok(ReadStatus::Ready),
            Ok(false) => Err(ProfileError::Cancelled),
            Err(error) => {
                self.check_reply(shared)?;
                match error {
                    WorkerError::Storage(StoreFailure::RequestExpired) => {
                        Err(StoreFailure::Busy.into())
                    }
                    WorkerError::Storage(StoreFailure::StalePlan) if lease.expired()? => {
                        Err(StoreFailure::Busy.into())
                    }
                    WorkerError::Storage(StoreFailure::StalePlan) => Err(self.stale(lease)),
                    error => Err(error.into()),
                }
            }
        }
    }

    pub(in crate::playback) fn check_reply(&self, shared: &Shared) -> Result<(), ProfileError> {
        shared.check_admission()?;
        if self.cancelled.load(Ordering::Acquire) {
            return Err(ProfileError::Cancelled);
        }
        Ok(())
    }
}
