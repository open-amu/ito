//! A writerless selection holds shared custody. Reading physical bytes alone
//! never authorizes playback, even after a successful audit.

use super::{FileId, ReadHandle};
use crate::store::StoreFailure;

/// A group holds a directory guard and at most [super::OPEN_FILES] hot files.
/// Reopening rechecks identity, ownership and link count. Writers and drain wait for
/// every group to close or drop. Drop abandons the final audit.
///
/// Only pinned descriptors transfer bytes. Each exact read needs a fresh path
/// audit and a nonempty range with an exclusive end representable by i64.
/// Failure clears the entire destination. The caller checks logical lengths,
/// verifies whole pieces and rechecks authorization before delivering bytes.
pub trait ManagedRead: ReadHandle + Send + 'static {
    /// Audit every original member under the original root and group lock.
    fn check_pins(&self) -> Result<(), StoreFailure>;

    /// A failed root or lease audit can defer a read. Neither answer grants it.
    fn is_lease_pending(&self) -> bool;

    /// Read the length of an audited selected pin. Sparse holes count toward EOF.
    fn payload_length(&self, file: FileId) -> Result<u64, StoreFailure>;

    /// Inspect EOF on an audited boundary pin. Retained bytes may outlive a selection.
    fn boundary_length(&self, index: usize) -> Result<u64, StoreFailure>;

    /// Read exactly at a file-relative position in the pinned selection.
    fn read_payload_at(
        &mut self,
        file: FileId,
        offset: u64,
        bytes: &mut [u8],
    ) -> Result<(), StoreFailure>;

    /// Read exactly at a torrent-relative position in a declared boundary file.
    fn read_boundary_at(
        &mut self,
        index: usize,
        offset: u64,
        bytes: &mut [u8],
    ) -> Result<(), StoreFailure>;
}
