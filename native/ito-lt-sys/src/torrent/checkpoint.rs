//! Recovery can offer old bytes for fresh hashing. Neither the checkpoint
//! bitmap nor a successful submission confers possession on its own.

use super::{NativeError, TorrentSession};

impl TorrentSession {
    /// Return an owned vector of at most 1,048,576 possession flags for
    /// the current picker. As with [Self::have], suspect pieces are false.
    /// Service outstanding work and inspect again on [NativeError::Busy].
    /// Revalidate before publishing a checkpoint, and rehash after restart.
    pub fn capture(&mut self) -> Result<Vec<bool>, NativeError> {
        self.handle()?.capture()
    }

    /// Inspect the expected hash for a restart candidate before pausing.
    /// A v2 magnet can still be missing some piece layers after discovery.
    /// Poll with a deadline or leave such candidates for a new download.
    /// This cannot authorize a transfer or establish possession.
    pub fn restart_ready(&mut self, index: u32) -> Result<bool, NativeError> {
        self.handle()?.restart_ready(index)
    }

    /// Rehash one candidate from the same authorized physical files under
    /// the initial selection. Requires a new paused session before network
    /// transfer. Offer whole pieces (including zero padding) in increasing
    /// index order. Service disk work until idle and check [Self::have].
    /// A failed hash or missing v2 proof consumes its index and reports
    /// [super::Ingest::Rejected]. Resuming ends the scan and
    /// closing cancels it. Retry only on [NativeError::Busy].
    pub fn restart_piece(&mut self, index: u32, bytes: &[u8]) -> Result<(), NativeError> {
        self.handle()?.restart_piece(index, bytes)
    }
}
