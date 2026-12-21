//! Demand is ephemeral. A read ID may update its deadline until the
//! matching result is consumed or a barrier withdraws that ID.

use super::{NativeError, TorrentSession};

/// Per-session limit including cancelled reads whose disk jobs are draining.
pub const MAX_READ_REQUESTS: usize = 8;
/// Logical bytes reserved across queued, in-flight and completed pieces.
pub const MAX_READ_BYTES: usize = 8 << 20;

impl TorrentSession {
    /// Set the remaining deadline (0 through i32::MAX milliseconds) on a
    /// selected piece. New requests use increasing nonzero IDs. The same ID
    /// and piece update one request. On [NativeError::Busy] keep servicing
    /// disk work and inspecting before retrying. A session reserves at most
    /// [MAX_READ_REQUESTS] pieces and [MAX_READ_BYTES] bytes.
    pub fn request_read(
        &mut self,
        request: u64,
        index: u32,
        deadline_ms: u32,
    ) -> Result<(), NativeError> {
        self.handle()?.request_read(request, index, deadline_ms)
    }

    /// Consume the matching successful read alert once. Call [Self::inspect]
    /// to collect alerts and [Self::service] for disk progress until ready.
    /// The caller owns the complete logical piece and must clip it to its
    /// authorized range. Pause, priority changes, loss and cancellation
    /// return [NativeError::Stale] for an old ID. Close drops all results.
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
