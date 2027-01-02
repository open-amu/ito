//! Demand is ephemeral. A read ID may update its deadline until the
//! matching result is consumed or a barrier withdraws that ID.

use super::{NativeError, TorrentSession};

/// Per-session limit including cancelled reads whose disk jobs are draining.
pub const MAX_READ_REQUESTS: usize = 8;
/// Logical bytes reserved across queued, in-flight and completed pieces.
pub const MAX_READ_BYTES: usize = 8 << 20;

impl TorrentSession {
    /// Collect read replies without a session fence. A true result only
    /// preserves playback authority from the last complete readback. On
    /// false, call [Self::inspect] before using any cached authorization.
    /// Discard cached layouts across pause queries and checkpoint capture,
    /// which can also replace the readback. Keep servicing disk work. Only
    /// a full readback can reconcile loss and release cancelled in-flight reads.
    pub fn collect(&mut self) -> Result<bool, NativeError> {
        self.handle()?.collect()
    }

    /// Set the remaining deadline (0 through i32::MAX milliseconds) on a
    /// selected piece. New requests use increasing nonzero IDs. The same ID
    /// and piece range update one request. None asks for the full piece
    /// (up to 4 MiB). Otherwise use a piece-local range of at most 8 MiB. On [NativeError::Busy] keep servicing
    /// disk work and inspecting before retrying. A session reserves at most
    /// [MAX_READ_REQUESTS] pieces and [MAX_READ_BYTES] bytes.
    pub fn request_read(
        &mut self,
        request: u64,
        index: u32,
        range: Option<core::ops::Range<u32>>,
        deadline_ms: u32,
    ) -> Result<(), NativeError> {
        let (start, length) = match range {
            None => (0, 0),
            Some(r) if r.start < r.end => (r.start, r.end - r.start),
            Some(_) => return Err(NativeError::Invalid),
        };
        self.handle()?
            .request_read(request, index, start, length, deadline_ms)
    }

    /// Consume the matching successful read alert once. Use [Self::collect]
    /// or [Self::inspect] for alerts and [Self::service] for disk progress.
    /// The caller owns the complete response and must clip it to its
    /// authorized range. Pause, priority changes, loss and cancellation
    /// return [NativeError::Stale] for an old ID. Close drops all results.
    /// A later upload fault can revoke a previously verified reply.
    /// [NativeError::PieceRecheckRequired] consumes this ID. Pause and
    /// reset before recovering that piece. Other pieces remain usable.
    pub fn poll_read(&mut self, request: u64) -> Result<Option<Vec<u8>>, NativeError> {
        self.handle()?.poll_read(request)
    }

    /// Drop the last interest in this request. Repeating the cancellation
    /// cannot revoke a newer ID. Continue pumping to drain outstanding I/O.
    pub fn cancel_read(&mut self, request: u64) -> Result<(), NativeError> {
        self.handle()?.cancel_read(request)
    }
}
