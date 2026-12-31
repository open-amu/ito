//! Lifetime totals distinguish queueing from submitted host I/O. Observations
//! never confer playback, upload, storage or shutdown authority.

use super::{NativeError, TorrentSession};

/// Session counters since the first observation. Totals saturate at u64::MAX.
/// Bytes count requests delivered to the host, regardless of eventual success.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DiskStats {
    /// Admitted jobs still waiting for service.
    pub queued: u64,
    /// Maximum waiting jobs, including uploads and fences.
    pub queue_peak: u64,
    /// Jobs that began execution, including cancellations.
    pub jobs: u64,
    /// Sum of admission-to-service delays, excluding the active job.
    pub queue_ns: u64,
    /// Peer receive suspensions plus writes that returned a throttle indication.
    pub throttles: u64,
    /// Wall time with at least one pending throttle, including an open interval.
    pub throttled_ns: u64,
    /// Upload blocks served from a previously verified piece.
    pub upload_hits: u64,
    /// Upload blocks that required a new piece verification attempt.
    pub upload_misses: u64,
    /// Payload bytes sent to the host for writing.
    pub write_bytes: u64,
    /// Playback and verification bytes requested from the host.
    pub read_bytes: u64,
    /// Peer upload bytes requested from the host before verification.
    pub upload_bytes: u64,
    /// Host read requests, including verification reads but excluding uploads.
    pub read_requests: u64,
    /// Playback SHA-1 attempts, including digest mismatches.
    pub v1_hashes: u64,
    /// Playback SHA-256 leaf attempts, including partial final leaves.
    pub v2_leaf_hashes: u64,
    /// Playback SHA-256 digests of leaf lists.
    pub v2_proof_hashes: u64,
    /// Cancelled, issued reads retired after a disk and alert fence.
    pub playback_drains: u64,
    /// Sum of cancellation-to-retirement intervals of those reads.
    pub playback_drain_ns: u64,
    /// Complete session readbacks, including pause and checkpoint queries.
    pub inspections: u64,
    /// Unfenced collections, including those requiring a new inspection.
    pub collections: u64,
}

impl TorrentSession {
    /// Enable diagnostics on the first call, without progressing any work.
    /// Further calls observe cumulative counters until this session closes.
    pub fn disk_stats(&mut self) -> Result<DiskStats, NativeError> {
        self.handle()?.disk_stats()
    }
}
