//! Native completion follows the release of every borrowed slice.
//! A deferred ticket keeps the session's one transfer block until reply.

use crate::{
    NativeError,
    ffi::torrent::{MAX_PIECE, MAX_TRANSFER, Request, Torrent},
};

/// Temporary logical disk operation. No native pointers or paths are exposed.
pub enum DiskRequest<'a> {
    /// Fill the entire buffer from previously written bytes. The range
    /// lies within one piece and may span several blocks.
    Read {
        /// Byte offset in the logical torrent.
        offset: u64,
        /// Initially zeroed. A short read must fail.
        bytes: &'a mut [u8],
    },
    /// An outbound peer read that fills part of one piece, possibly several
    /// blocks. Failure closes the native upload gate. A failed read
    /// through verified pins marks the piece suspect. Neither outcome
    /// fails an unrelated control.
    UploadRead {
        /// Byte offset within the torrent.
        offset: u64,
        /// Initially zeroed. A short read must fail.
        bytes: &'a mut [u8],
    },
    /// Replace whole blocks from a block boundary within one piece. Only
    /// the last block may be short. A partial write must invalidate coverage.
    Write {
        /// Byte offset in the logical torrent.
        offset: u64,
        /// Owned copy of the native request.
        bytes: &'a [u8],
    },
    /// Fence a rejected piece before retry. This grants no read authority.
    Clear {
        /// First logical byte of the piece.
        offset: u64,
        /// Piece extent, including padding.
        length: u32,
    },
    /// Flush all outstanding writes on the pinned group.
    Flush,
}

struct Ticket<'a> {
    handle: &'a mut Torrent,
    number: u64,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if self.number != 0 {
            let _ = self.handle.complete(self.number, false, &[]);
        }
    }
}

impl super::TorrentSession {
    /// Service at most one disk ticket without waiting. None means no work.
    /// An operation error is reported to the worker before returning it.
    /// Unwinding the Rust closure also fails the ticket locally.
    pub fn service<E>(
        &mut self,
        apply: impl FnOnce(DiskRequest<'_>) -> Result<(), E>,
    ) -> Result<Option<Result<(), E>>, NativeError> {
        self.service_with_flush_retry(apply, |_| false)
    }

    /// Service one request as in [Self::service]. On a flush error only,
    /// return the error but defer the native reply if `retry_flush` agrees.
    /// The owner must poll again. The next service call receives the same
    /// flush before any later work, without a new waiter signal. At most
    /// one ticket is retained, with no data. Close or drop cancels it.
    /// An unwind fails the ticket. Data requests are never repeated.
    pub fn service_with_flush_retry<E>(
        &mut self,
        apply: impl FnOnce(DiskRequest<'_>) -> Result<(), E>,
        retry_flush: impl FnOnce(&E) -> bool,
    ) -> Result<Option<Result<(), E>>, NativeError> {
        self.service_ticket(
            apply,
            |kind, cause| kind == 4 && retry_flush(cause),
            |_| false,
        )
    }

    /// Service one request during a paused recheck. On a read, write or
    /// flush error, return the error but defer completion if `retry` agrees.
    /// Agree only if the same range can safely be retried through the
    /// same pins. Never retry an uncertain write. The next service call
    /// gets the same ticket without another signal, with a cleared read
    /// buffer or the original write bytes. Close or drop cancels it.
    /// An unwind fails the ticket. Uploads and clears always finish once.
    pub fn service_with_recheck_retry<E>(
        &mut self,
        apply: impl FnOnce(DiskRequest<'_>) -> Result<(), E>,
        retry: impl FnOnce(&E) -> bool,
    ) -> Result<Option<Result<(), E>>, NativeError> {
        self.service_with_upload_refusal(apply, retry, |_| false)
    }

    /// Service as in [Self::service_with_recheck_retry]. For a failed
    /// upload read only, `refused` can report that the original file pins
    /// could not be verified. Withdraw the grant before rejecting that
    /// request. A short read through verified pins still requires recheck.
    pub fn service_with_upload_refusal<E>(
        &mut self,
        apply: impl FnOnce(DiskRequest<'_>) -> Result<(), E>,
        retry: impl FnOnce(&E) -> bool,
        refused: impl FnOnce(&E) -> bool,
    ) -> Result<Option<Result<(), E>>, NativeError> {
        self.service_ticket(
            apply,
            |kind, cause| matches!(kind, 1 | 2 | 4) && retry(cause),
            refused,
        )
    }

    fn service_ticket<E>(
        &mut self,
        apply: impl FnOnce(DiskRequest<'_>) -> Result<(), E>,
        retry: impl FnOnce(u32, &E) -> bool,
        refused: impl FnOnce(&E) -> bool,
    ) -> Result<Option<Result<(), E>>, NativeError> {
        let handle = self.live.as_mut().ok_or(NativeError::Stale)?;
        let block = &mut self.block;
        // Only poll can replace a write's owned bytes. A repeated read
        // starts empty even if the previous attempt filled part of it.
        let current = match self.pending_ticket.take() {
            Some(request) => request,
            None => handle.poll(block)?,
        };
        let Request {
            ticket,
            offset,
            kind,
            length,
        } = current;
        if ticket == 0 {
            return if (kind, offset, length) == (0, 0, 0) {
                Ok(None)
            } else {
                Err(NativeError::Protocol)
            };
        }
        let mut guard = Ticket {
            handle,
            number: ticket,
        };
        let n = length as usize;
        let request = match kind {
            1 | 2 | 5 if (1..=MAX_TRANSFER).contains(&n) => {
                let bytes = block.get_mut(..n).ok_or(NativeError::Protocol)?;
                if kind == 2 {
                    DiskRequest::Write { offset, bytes }
                } else {
                    bytes.fill(0);
                    if kind == 5 {
                        DiskRequest::UploadRead { offset, bytes }
                    } else {
                        DiskRequest::Read { offset, bytes }
                    }
                }
            }
            3 if (1..=MAX_PIECE).contains(&n) => DiskRequest::Clear { offset, length },
            4 if offset == 0 && length == 0 => DiskRequest::Flush,
            _ => return Err(NativeError::Protocol),
        };
        let result = apply(request);
        if result.as_ref().is_err_and(|cause| retry(kind, cause)) {
            self.pending_ticket = Some(current);
            guard.number = 0;
            return Ok(Some(result));
        }
        if kind == 5 && result.as_ref().is_err_and(refused) {
            guard.handle.set_upload(false)?;
        }
        let response = if matches!(kind, 1 | 5) && result.is_ok() {
            block.get(..n).ok_or(NativeError::Protocol)?
        } else {
            &[]
        };
        guard.number = 0;
        guard.handle.complete(ticket, result.is_ok(), response)?;
        Ok(Some(result))
    }
}
