//! Submit each staged piece to the fresh paused picker exactly once.
//! Retained bytes have no authority until native verification.

use super::*;
use ito_lt_sys::TorrentLayout;
use ito_ports::store::StoreFailure;
use std::task::Poll;

// An outage suspends only the read of this piece. Keep the cursor in
// its original phase, without repeating reset, priorities or ingestion.
#[derive(Default)]
pub(super) struct ReadCursor<T> {
    position: T,
    retry: Option<AuditRetry>,
}

impl<T> ReadCursor<T> {
    fn poll<B, E>(
        &mut self,
        read: impl FnOnce() -> std::result::Result<Poll<B>, E>,
    ) -> std::result::Result<Poll<B>, E> {
        let now = Instant::now();
        let next = match self.retry {
            None => AuditRetry::first(now),
            Some(retry) => {
                let Some(next) = retry.next(now) else {
                    return Ok(Poll::Pending);
                };
                next
            }
        };
        let result = read()?;
        self.retry = result.is_pending().then_some(next);
        Ok(result)
    }
}

impl<W: ManagedWrite> Live<W> {
    pub(super) fn save(
        &mut self,
        cursor: &mut ReadCursor<u32>,
        selection: &Selection,
    ) -> Result<Option<Step>> {
        let Some(index) = self.disk.next_candidate(cursor.position) else {
            return Ok(None);
        };
        if self.native.have(index)? {
            match cursor.poll(|| self.disk.try_stage_verified(index, selection)) {
                Ok(Poll::Pending) => return Ok(Some(Step::Wait)),
                Ok(Poll::Ready(_)) => {}
                Err(_) => {
                    self.disk
                        .cancel_reselection(selection)
                        .map_err(DriverError::Storage)?;
                    return Ok(Some(Step::Refused));
                }
            }
        }
        cursor.position = index.checked_add(1).ok_or(DriverError::Invalid)?;
        Ok(Some(Step::Continue))
    }

    pub(super) fn recheck(
        &mut self,
        cursor: &mut ReadCursor<Option<u32>>,
        snapshot: &TorrentLayout,
    ) -> Result<Step> {
        if let Some(index) = cursor.position.take() {
            self.verified_ingest(index, snapshot)?;
        }
        let Some(index) = self.disk.next_staged() else {
            return Ok(Step::Inspect);
        };
        let bytes = match cursor.poll(|| self.disk.try_read_staged(index)) {
            Ok(Poll::Ready(bytes)) => bytes,
            Ok(Poll::Pending) => return Ok(Step::Wait),
            // The new picker starts empty. A consumed, unreadable
            // candidate proves nothing about this piece or the priorities.
            Err(StoreFailure::Unauthorized | StoreFailure::Unavailable)
                if self.disk.next_staged() != Some(index) =>
            {
                return Ok(Step::Continue);
            }
            Err(error) => return Err(DriverError::Storage(error)),
        };
        self.native.recheck(index, &bytes)?;
        cursor.position = Some(index);
        Ok(Step::Continue)
    }
}
