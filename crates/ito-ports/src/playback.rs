//! A verified piece is intermediate host data. It may include unselected
//! neighbors. Only the runtime holding a current grant may cut it for a reader.

mod store;
#[cfg(test)]
mod tests;

use crate::{session::DriverSession, store::StoreFailure};
use alloc::vec::Vec;
use core::num::NonZeroU64;
use ito_domain::{Binding, SelectionKey};
pub use store::{PlaybackGrant, PlaybackSource, PlaybackStore};

/// Fill the whole slice synchronously at a piece-relative offset through
/// the current read guard. No callback outlives that guard.
pub type PieceRead<'a> = dyn FnMut(u32, &mut [u8]) -> Result<(), StoreFailure> + 'a;

/// An immutable proof source for a single manifest. A writerless playback
/// owner charges the retained proof table for the lifetime of this verifier.
pub trait PieceVerifier: Send + 'static {
    /// Validate the identity, layout and any piece layers before the first read.
    fn from_metainfo(
        metainfo: &crate::sources::MetainfoBytes,
        manifest: &ito_domain::FileManifest,
    ) -> Result<Self, StoreFailure>
    where
        Self: Sized;

    /// Check one whole logical piece including virtual padding. Only a failed
    /// content check may return PieceRecheckRequired for this piece.
    fn verify(&self, piece: u32, bytes: &[u8]) -> Result<(), StoreFailure>;

    /// Check every block synchronously through the current pinned reader.
    /// Replace any prior proof. Keep only the authenticated digests of this
    /// piece until a read failure, a new scan or release of this owner.
    fn scan(&mut self, piece: u32, read: &mut PieceRead<'_>) -> Result<(), StoreFailure>;

    /// Recheck complete overlapping blocks through the same pins. The
    /// offset is relative to the piece. Leave output untouched on error.
    fn copy(
        &mut self,
        piece: u32,
        offset: u32,
        output: &mut [u8],
        read: &mut PieceRead<'_>,
    ) -> Result<(), StoreFailure>;
}

/// Monotonic number of one native piece read, independent of reader IDs
/// and the generations of windows sharing that read. A raw number cannot
/// replace a request identity, even if it is known to be nonzero.
///
/// ```
/// use core::num::NonZeroU64;
/// use ito_ports::playback::{PieceRequest, ReadId};
/// fn check(request: &mut PieceRequest, serial: NonZeroU64) {
///     assert_eq!(ReadId::new(serial.get()), Some(request.read_id));
/// }
/// ```
///
/// ```compile_fail
/// use core::num::NonZeroU64;
/// use ito_ports::playback::{PieceRequest, ReadId};
/// fn check(request: &mut PieceRequest, serial: NonZeroU64) {
///     assert_eq!(ReadId::new(serial.get()), Some(request.read_id));
///     request.read_id = serial;
/// }
/// ```
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ReadId(NonZeroU64);

impl ReadId {
    /// Decode a host-issued request number. Zero is reserved by the bridge.
    pub const fn new(raw: u64) -> Option<Self> {
        match NonZeroU64::new(raw) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }

    /// Numeric representation for the native boundary.
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

/// Identity of one native read shared by all interested playback windows.
/// A completed or cancelled ID never names another read in this binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PieceRequest {
    /// Exact writer, including its original driver session.
    pub binding: Binding,
    /// Currently installed and confirmed choice.
    pub selection: SelectionKey,
    /// Member that initiated this read. During a restart, a different
    /// member sharing the piece cannot borrow this file's admission.
    pub file: ito_domain::FileId,
    /// Host-issued, strictly increasing on first submission.
    pub read_id: ReadId,
    /// Zero-based manifest piece, including any padding.
    pub index: u32,
    /// A bounded slice in piece coordinates, or the whole cacheable piece.
    pub range: Option<ito_domain::ByteRange>,
}

/// Host-only, nonblocking reads. Each outstanding request owns bounded
/// native capacity until successful delivery, cancellation or retirement.
/// Losing visibility, changing selection or pausing fences old completions.
/// A lookup or cancellation cannot authorize a new transfer.
pub trait PlaybackDriver: DriverSession {
    /// During restart only, confirm every overlapping piece on this
    /// installed picker. No inherited bitmap is evidence of possession.
    /// Drivers without this capability must wait for normal transfer.
    fn check_recheck(&self, _grant: PlaybackGrant) -> Result<(), StoreFailure> {
        Err(StoreFailure::Busy)
    }

    /// Set the remaining deadline, or update an existing request in place.
    /// Busy leaves a new request unaccepted. Never issue duplicate reads.
    fn request_piece(&self, request: PieceRequest, deadline_ms: u32) -> Result<(), StoreFailure>;

    /// Service bounded work. Only successful, correlated, verified reads
    /// can return bytes. None means the same request still owns its slot.
    /// Unavailable permits a fresh read after cleanup. PieceRecheckRequired
    /// consumes the request and names the affected piece. Pause and recheck
    /// the confirmed selection before trusting that piece again.
    fn poll_piece(&self, request: PieceRequest) -> Result<Option<Vec<u8>>, StoreFailure>;

    /// Withdraw the final interest. A late completion must be discarded.
    /// Repeating this cleanup cannot affect a newer request for the same piece.
    fn cancel_piece(&self, request: PieceRequest) -> Result<(), StoreFailure>;
}
