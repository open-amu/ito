//! A ticket is borrowed for exactly one synchronous Rust operation. Native
//! completion occurs after the operation has returned and released its slice.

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
    /// blocks. Failure closes the native upload gate and marks the piece
    /// suspect. It must not fail an unrelated control.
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

pub(super) fn service<E>(
    handle: &mut Torrent,
    block: &mut [u8],
    apply: impl FnOnce(DiskRequest<'_>) -> Result<(), E>,
) -> Result<Option<Result<(), E>>, NativeError> {
    let Request {
        ticket,
        offset,
        kind,
        length,
    } = handle.poll(block)?;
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
    let response = if matches!(kind, 1 | 5) && result.is_ok() {
        block.get(..n).ok_or(NativeError::Protocol)?
    } else {
        &[]
    };
    guard.number = 0;
    guard.handle.complete(ticket, result.is_ok(), response)?;
    Ok(Some(result))
}
