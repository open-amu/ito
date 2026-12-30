//! A worker can finish before cancellation, lease expiry or shutdown.
//! Decide whether to deliver only after the caller receives its own reply.

use super::{PlaybackReader, ProfileError, ReadStatus, Reply, Shared, StoreFailure};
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
        result: Receiver<Reply>,
        deadline: Instant,
        output: &mut [u8],
    ) -> Result<ReadStatus, ProfileError> {
        let response = result.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        // The worker can win the send while cancellation wins delivery.
        self.check_reply(shared)?;
        shared.ensure_open()?;
        let bytes = match response {
            Ok(Ok(Some(bytes))) => bytes,
            Ok(Ok(None)) | Err(RecvTimeoutError::Timeout) => return Ok(ReadStatus::TimedOut),
            Ok(Err(error)) => return Err(error),
            Err(RecvTimeoutError::Disconnected) => return Err(ProfileError::ReaderClosed),
        };
        match bytes.copy_to_unless_cancelled(&*shared.store, output, &self.cancelled) {
            Ok(true) => Ok(ReadStatus::Ready),
            Ok(false) => Err(ProfileError::Cancelled),
            Err(error) => {
                // Closing the lease can revoke the grant during the recheck.
                self.check_reply(shared)?;
                match error {
                    WorkerError::Storage(StoreFailure::RequestExpired) => Ok(ReadStatus::TimedOut),
                    error => Err(error.into()),
                }
            }
        }
    }

    fn check_reply(&self, shared: &Shared) -> Result<(), ProfileError> {
        shared.check_admission()?;
        if self.cancelled.load(Ordering::Acquire) {
            return Err(ProfileError::Cancelled);
        }
        if self.wake.is_closed() {
            return Err(ProfileError::ReaderClosed);
        }
        Ok(())
    }
}
