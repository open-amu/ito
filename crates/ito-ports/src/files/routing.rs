//! Only pieces intersecting a selected, nonempty file can be transferred.
//! Their unselected neighbors share one sparse file at absolute offsets.

mod transfer;
pub use transfer::{Slice, Transfer};

use alloc::vec::Vec;
use core::ops::Range;

use ito_domain::{FileId, FileManifest, LayoutEntry, Selection};

use super::StoreFailure;

type Result<T> = core::result::Result<T, StoreFailure>;
/// Transfer block of the managed disk.
pub const BLOCK: u64 = 16 * 1024;

/// The only legal source or sink for one contiguous file span.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    /// Offset within a selected file.
    Payload(FileId),
    /// Absolute offset within the boundary file.
    Boundary,
    /// Virtual zeros with no associated file.
    Padding,
}

struct Extent {
    bytes: Range<u64>,
    destination: Destination,
}

/// The immutable physical layout of one installed choice.
///
/// ```
/// use ito_ports::files::routing::Routes;
/// fn selected(routes: &Routes) -> bool { routes.selects(0) }
/// ```
///
/// ```compile_fail
/// use ito_ports::files::routing::Routes;
/// fn resize(routes: &mut Routes) { routes.total = 1; }
/// ```
pub struct Routes {
    extents: Vec<Extent>,
    selected: Vec<Range<u64>>,
    total: u64,
    piece_length: u64,
}

impl Routes {
    /// Reject a selection belonging to another manifest.
    pub fn new(manifest: &FileManifest, selection: &Selection) -> Result<Self> {
        let slots = selection
            .priorities(manifest)
            .map_err(|_| StoreFailure::InvalidPlan)?;
        let piece_length = manifest.piece_length();
        let mut extents: Vec<Extent> = Vec::with_capacity(manifest.slot_count());
        let mut selected = Vec::with_capacity(selection.files().len());
        let mut start = 0_u64;
        for (entry, enabled) in manifest.entries().into_iter().zip(slots) {
            let (length, destination) = match entry {
                LayoutEntry::Payload { bytes: 0, .. } => continue,
                LayoutEntry::Payload { file_id, bytes } if enabled => {
                    (bytes, Destination::Payload(file_id))
                }
                LayoutEntry::Payload { bytes, .. } => (bytes, Destination::Boundary),
                LayoutEntry::Padding { bytes } => (bytes, Destination::Padding),
            };
            let end = start.checked_add(length).ok_or(StoreFailure::OutOfRange)?;
            if enabled {
                selected.push(start / piece_length..end.div_ceil(piece_length));
            }
            // Thousands of adjacent unselected slots need only one boundary
            // transfer. Selected files have unique IDs and remain separate.
            if let Some(previous) = extents.last_mut()
                && previous.destination == destination
            {
                previous.bytes.end = end;
            } else {
                extents.push(Extent {
                    bytes: start..end,
                    destination,
                });
            }
            start = end;
        }
        Ok(Self {
            extents,
            selected,
            total: start,
            piece_length,
        })
    }

    /// Any nonempty range inside one piece. The native bridge merges
    /// adjacent block reads, so a request is not limited to one block.
    pub fn request(&self, offset: u64, count: usize) -> Result<Transfer<'_>> {
        let length = u64::try_from(count).map_err(|_| StoreFailure::OutOfRange)?;
        let end = offset.checked_add(length).ok_or(StoreFailure::OutOfRange)?;
        if !(1..=self.piece_length).contains(&length)
            || end > self.total
            || (end - 1) / self.piece_length != offset / self.piece_length
        {
            return Err(StoreFailure::OutOfRange);
        }
        self.transfer(offset, end)
    }

    /// True if this piece contributes to a selected file.
    pub fn selects(&self, piece: u64) -> bool {
        let index = self.selected.partition_point(|span| span.end <= piece);
        self.selected
            .get(index)
            .is_some_and(|span| span.contains(&piece))
    }

    /// Skip unselected gaps without a manifest-sized bitmap. Starting
    /// after the last hit counts overlapping selections only once.
    pub fn next_selected_piece(&self, from: u32) -> Result<Option<u32>> {
        let from = u64::from(from);
        let index = self.selected.partition_point(|span| span.end <= from);
        self.selected
            .get(index)
            .map(|span| u32::try_from(from.max(span.start)).map_err(|_| StoreFailure::OutOfRange))
            .transpose()
    }

    /// A whole piece includes its padding even when a payload ends earlier.
    pub fn piece(&self, piece: u32) -> Result<Transfer<'_>> {
        let offset = u64::from(piece)
            .checked_mul(self.piece_length)
            .filter(|&start| start < self.total)
            .ok_or(StoreFailure::OutOfRange)?;
        let end = offset
            .checked_add(self.piece_length)
            .ok_or(StoreFailure::OutOfRange)?;
        self.transfer(offset, end.min(self.total))
    }

    fn transfer(&self, offset: u64, end: u64) -> Result<Transfer<'_>> {
        if !self.selects(offset / self.piece_length) {
            return Err(StoreFailure::Unauthorized);
        }
        let first = self
            .extents
            .partition_point(|extent| extent.bytes.end <= offset);
        let last = self
            .extents
            .partition_point(|extent| extent.bytes.start < end);
        Ok(Transfer {
            extents: &self.extents[first..last],
            offset,
            end,
        })
    }

    /// Validate the entire transfer before modifying even the first file.
    /// Each piece starts its own block grid, including short v1 pieces.
    /// A block may omit trailing padding, but no physical bytes.
    pub fn block(&self, offset: u64, bytes: &[u8]) -> Result<Transfer<'_>> {
        let remaining = self
            .total
            .checked_sub(offset)
            .ok_or(StoreFailure::OutOfRange)?;
        let within = offset % self.piece_length;
        let width = remaining.min(self.piece_length - within).min(BLOCK) as usize;
        if !within.is_multiple_of(BLOCK) || bytes.is_empty() || bytes.len() > width {
            return Err(StoreFailure::OutOfRange);
        }
        let transfer = self.request(offset, width)?;
        for slice in transfer.slices() {
            match slice.destination {
                Destination::Padding => {
                    let start = slice.buffer.start.min(bytes.len());
                    let end = slice.buffer.end.min(bytes.len());
                    if bytes[start..end].iter().any(|&byte| byte != 0) {
                        return Err(StoreFailure::InvalidPlan);
                    }
                }
                Destination::Payload(_) | Destination::Boundary
                    if slice.buffer.end > bytes.len() =>
                {
                    return Err(StoreFailure::OutOfRange);
                }
                Destination::Payload(_) | Destination::Boundary => {}
            }
        }
        Ok(transfer)
    }
}
