//! Native requests use only a number. Retain the complete host identity
//! until the corresponding alert is consumed, cancelled or lost.

use ito_lt_sys::{MAX_READ_REQUESTS, NativeError, TorrentLayout, TorrentSession};
use ito_ports::{
    playback::{PieceRequest, ReadId},
    store::StoreFailure,
};

/// Owned by one live binding. Both lists are bounded by the native slot
/// count. Only active reads hold bytes, all of them in the native queue.
/// Retirement closes that queue before releasing any route.
#[derive(Default)]
pub(in crate::backend::transfer) struct Requests {
    latest: Option<ReadId>,
    loss_epoch: u64,
    active: Vec<PieceRequest>,
    lost: Vec<PieceRequest>,
}

impl Requests {
    pub(in crate::backend::transfer) fn observe(&mut self, snapshot: &TorrentLayout) {
        // A pause query or a checkpoint can consume a gap and cancel
        // reads before the next inspection already sees a healthy picker.
        let lost = self.loss_epoch != snapshot.loss_epoch;
        self.loss_epoch = snapshot.loss_epoch;
        if (lost || !snapshot.checked) && !self.active.is_empty() {
            self.lost = std::mem::take(&mut self.active);
        }
    }

    fn position(&self, request: PieceRequest) -> Result<Option<usize>, StoreFailure> {
        let position = self
            .active
            .iter()
            .position(|item| item.read_id == request.read_id);
        if position.is_some_and(|i| self.active[i] != request) {
            return Err(StoreFailure::StalePlan);
        }
        Ok(position)
    }

    pub(super) fn submit(
        &mut self,
        native: &mut TorrentSession,
        request: PieceRequest,
        deadline_ms: u32,
    ) -> Result<(), StoreFailure> {
        let first = self.position(request)?.is_none();
        if first {
            if self.lost.contains(&request) {
                return Err(StoreFailure::Unavailable);
            }
            if self.latest.is_some_and(|latest| request.read_id <= latest) {
                return Err(StoreFailure::StalePlan);
            }
            if self.active.len() >= MAX_READ_REQUESTS {
                return Err(StoreFailure::Busy);
            }
        }
        native
            .request_read(
                request.read_id.get(),
                request.index,
                request.range.map(|r| r.start() as u32..r.end() as u32),
                deadline_ms,
            )
            .map_err(failure)?;
        if first {
            self.latest = Some(request.read_id);
            self.active.push(request);
        }
        Ok(())
    }

    pub(super) fn poll(
        &mut self,
        native: &mut TorrentSession,
        request: PieceRequest,
        length: usize,
    ) -> Result<Option<Vec<u8>>, StoreFailure> {
        let Some(index) = self.position(request)? else {
            return Err(if self.lost.contains(&request) {
                StoreFailure::Unavailable
            } else {
                StoreFailure::StalePlan
            });
        };
        let result = native.poll_read(request.read_id.get());
        let bytes = match result {
            Ok(None) => return Ok(None),
            Ok(Some(bytes)) => bytes,
            Err(NativeError::PieceRecheckRequired) => {
                self.active.swap_remove(index);
                return Err(StoreFailure::PieceRecheckRequired {
                    piece_index: request.index,
                });
            }
            Err(error) => return Err(failure(error)),
        };
        self.active.swap_remove(index);
        if bytes.len() != length {
            return Err(StoreFailure::Unavailable);
        }
        Ok(Some(bytes))
    }

    pub(super) fn cancel(
        &mut self,
        native: &mut TorrentSession,
        request: PieceRequest,
    ) -> Result<(), StoreFailure> {
        if let Some(index) = self.position(request)? {
            native.cancel_read(request.read_id.get()).map_err(failure)?;
            self.active.swap_remove(index);
        }
        Ok(())
    }

    pub(super) fn cancel_all(&mut self, native: &mut TorrentSession) -> Result<(), NativeError> {
        while let Some(request) = self.active.last() {
            native.cancel_read(request.read_id.get())?;
            self.active.pop();
        }
        Ok(())
    }
}

fn failure(error: NativeError) -> StoreFailure {
    match error {
        NativeError::Busy => StoreFailure::Busy,
        NativeError::Invalid => StoreFailure::OutOfRange,
        NativeError::Stale => StoreFailure::StalePlan,
        NativeError::PieceRecheckRequired
        | NativeError::Failed
        | NativeError::Protocol
        | NativeError::Version(_) => StoreFailure::Unavailable,
    }
}
