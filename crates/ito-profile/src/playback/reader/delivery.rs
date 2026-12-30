//! A worker can finish before cancellation, lease expiry or shutdown.
//! Decide whether to deliver only after the caller receives its own reply.

use super::{PlaybackReader, ProfileError, ReadStatus, Reply, Requests, Shared, StoreFailure};
use ito_runtime::WorkerError;
use std::{
    sync::{
        atomic::Ordering,
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::Instant,
};

impl PlaybackReader {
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
            Ok(Err(ProfileError::Storage(StoreFailure::StalePlan)))
            | Err(RecvTimeoutError::Disconnected) => return Err(ProfileError::ReaderClosed),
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
                    WorkerError::Storage(StoreFailure::StalePlan) => {
                        Err(ProfileError::ReaderClosed)
                    }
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
