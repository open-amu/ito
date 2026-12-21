//! A verified piece is intermediate host data. It may include unselected
//! neighbors. Only the runtime holding a current grant may cut it for a reader.

mod store;

use crate::{session::DriverSession, store::StoreFailure};
use alloc::vec::Vec;
use core::num::NonZeroU64;
use ito_domain::{Binding, SelectionKey};
pub use store::{PlaybackGrant, PlaybackStore};

/// Identity of one native read shared by all interested playback windows.
/// A completed or cancelled ID never names another read in this binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PieceRequest {
    /// Exact writer, including its original driver session.
    pub binding: Binding,
    /// Currently installed and confirmed choice.
    pub selection: SelectionKey,
    /// Host-issued, strictly increasing on first submission.
    pub id: NonZeroU64,
    /// Zero-based manifest piece, including any padding.
    pub index: u32,
}

/// Host-only, nonblocking reads. Each outstanding request owns bounded
/// native capacity until successful delivery, cancellation or retirement.
/// Losing visibility, changing selection or pausing fences old completions.
/// A lookup or cancellation cannot authorize a new transfer.
pub trait PlaybackDriver: DriverSession {
    /// Set the remaining deadline, or update an existing request in place.
    /// Busy leaves a new request unaccepted. Never issue duplicate reads.
    fn request_piece(&self, request: PieceRequest, deadline_ms: u32) -> Result<(), StoreFailure>;

    /// Service bounded work. Only successful, correlated, verified reads
    /// can return bytes. None means the same request still owns its slot.
    fn poll_piece(&self, request: PieceRequest) -> Result<Option<Vec<u8>>, StoreFailure>;

    /// Withdraw the final interest. A late completion must be discarded.
    /// Repeating this cleanup cannot affect a newer request for the same piece.
    fn cancel_piece(&self, request: PieceRequest) -> Result<(), StoreFailure>;
}
