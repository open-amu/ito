//! A transfer cannot escape the authorized piece. Every destination maps
//! to a disjoint interval of the caller's exact-size buffer.

use super::{Destination, Extent, FileId, Result, StoreFailure};
use core::ops::Range;

/// A checked nonempty request inside one selected piece.
///
/// ```
/// use ito_ports::files::routing::Transfer;
/// fn length(request: Transfer<'_>) -> usize { request.byte_count() }
/// ```
///
/// ```compile_fail
/// use ito_ports::files::routing::Transfer;
/// fn extend(request: &mut Transfer<'_>) { request.end = u64::MAX; }
/// ```
pub struct Transfer<'a> {
    pub(super) extents: &'a [Extent],
    pub(super) offset: u64,
    pub(super) end: u64,
}

/// The intersection of a checked request with a single extent.
pub struct Slice {
    /// Physical location or virtual padding.
    pub destination: Destination,
    /// First byte within the destination.
    pub offset: u64,
    /// Logical torrent interval.
    pub absolute: Range<u64>,
    /// Interval within the requested buffer.
    pub buffer: Range<usize>,
}

impl Transfer<'_> {
    /// Exact nonzero buffer size.
    pub fn byte_count(&self) -> usize {
        (self.end - self.offset) as usize
    }

    /// Fill one exact request. Only virtual padding may be synthesized.
    /// The callback receives a selected file or None for the boundary file.
    pub fn read(
        &self,
        bytes: &mut [u8],
        mut read: impl FnMut(Option<FileId>, u64, &mut [u8]) -> Result<()>,
    ) -> Result<()> {
        if bytes.len() != self.byte_count() {
            return Err(StoreFailure::OutOfRange);
        }
        for slice in self.slices() {
            let target = &mut bytes[slice.buffer];
            match slice.destination {
                Destination::Padding => target.fill(0),
                Destination::Payload(file) => read(Some(file), slice.offset, target)?,
                Destination::Boundary => read(None, slice.offset, target)?,
            }
        }
        Ok(())
    }

    /// Ordered, contiguous and disjoint segments.
    pub fn slices(&self) -> impl Iterator<Item = Slice> {
        self.extents.iter().map(|extent| {
            let start = self.offset.max(extent.bytes.start);
            let end = self.end.min(extent.bytes.end);
            let offset = match extent.destination {
                Destination::Payload(_) => start - extent.bytes.start,
                Destination::Boundary | Destination::Padding => start,
            };
            // Every request fits in a piece even for a file beyond the
            // host's addressable memory.
            let buffer = (start - self.offset) as usize..(end - self.offset) as usize;
            Slice {
                destination: extent.destination,
                offset,
                absolute: start..end,
                buffer,
            }
        })
    }
}
