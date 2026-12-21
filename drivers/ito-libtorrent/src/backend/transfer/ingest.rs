//! Both reselecting files and restarting a writer replay whole pieces.
//! A completed submission has to agree with the picker's actual decision.

use super::{DriverError, Live, ManagedWrite, Result, TorrentLayout};
use ito_lt_sys::Ingest;

/// Progress of the most recent whole-piece hash operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PieceState {
    /// No work outstanding. Query possession separately.
    Idle,
    /// Keep pumping. Do not supply another piece yet.
    Pending,
    /// Hash verification failed. The failed piece can be replaced.
    Rejected,
}

impl PieceState {
    pub(super) fn observed(ingest: Ingest) -> Self {
        match ingest {
            Ingest::Idle => Self::Idle,
            Ingest::Pending => Self::Pending,
            Ingest::Rejected => Self::Rejected,
        }
    }
}

impl<W: ManagedWrite> Live<W> {
    pub(super) fn verified_ingest(&mut self, index: u32, snapshot: &TorrentLayout) -> Result<bool> {
        // A changed physical byte merely loses this candidate. A mismatch
        // between the picker and its completed operation is a backend fault.
        match (self.native.have(index)?, snapshot.ingest) {
            (true, Ingest::Idle) => Ok(true),
            (false, Ingest::Rejected) => Ok(false),
            _ => Err(DriverError::Native),
        }
    }
}
