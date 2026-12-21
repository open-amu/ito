//! Construct cuts in checked manifest coordinates. File and piece offsets
//! for a cut must always describe the same bytes.

use core::ops::Range;

use super::ByteRange;
use crate::{FileId, FileSpan, ManifestId, TransitionError};

/// A file-relative request checked against one immutable payload span.
/// Mapping alone proves neither content verification nor read visibility.
///
/// ```
/// use ito_domain::{FileSpan, PieceMap};
/// fn belongs_to(map: &PieceMap, file: FileSpan) -> bool { map.file() == file }
/// ```
///
/// ```compile_fail
/// use ito_domain::{FileSpan, PieceMap};
/// fn belongs_to(map: &PieceMap, file: FileSpan) -> bool { map.file() == file }
/// fn forge(map: &mut PieceMap, file: FileSpan) { map.file = file; }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PieceMap {
    file: FileSpan,
    absolute: ByteRange,
}

impl PieceMap {
    /// Reject the entire request if any byte lies outside this payload.
    pub fn new(file: FileSpan, range: ByteRange) -> Result<Self, TransitionError> {
        if range.end() > file.length() {
            return Err(TransitionError::InvalidRange);
        }
        let start = file
            .offset()
            .checked_add(range.start())
            .ok_or(TransitionError::RangeOverflow)?;
        let absolute = ByteRange::from_offset(start, range.length())?;
        Ok(Self { file, absolute })
    }

    /// The payload that supplies the coordinate system and manifest identity.
    pub fn file(&self) -> FileSpan {
        self.file
    }

    /// Requested interval relative to the start of the payload.
    pub fn file_range(&self) -> ByteRange {
        self.absolute.relative_to(self.file.offset())
    }

    /// Half-open range of zero-based piece indices touched by this request.
    pub fn piece_indices(&self) -> Range<u64> {
        let width = self.file.piece_length();
        self.absolute.start() / width..self.absolute.end().div_ceil(width)
    }

    /// Visit one slice per touched piece in order, with constant memory.
    /// Dropping the iterator discards the remaining work without side effects.
    pub fn slices(&self) -> impl Iterator<Item = PieceSlice> {
        let width = self.file.piece_length();
        let mut cursor = self.absolute.start();
        let end = self.absolute.end();
        core::iter::from_fn(move || {
            if cursor == end {
                return None;
            }
            let start = cursor;
            // A nominal piece end can exceed u64::MAX. Count only the bytes
            // of this request left after the cut, then use its checked end.
            let capacity = width - start % width;
            let remaining = (end - start).saturating_sub(capacity);
            cursor = end - remaining;
            Some(PieceSlice(Self {
                file: self.file,
                absolute: ByteRange { start, end: cursor },
            }))
        })
    }
}

/// A single piece's contribution to a request. Only the returned subrange
/// can be delivered to the reader, even if the entire piece was verified.
///
/// ```
/// use ito_domain::{PieceMap, PieceSlice};
/// fn first(map: PieceMap) -> PieceSlice { map.slices().next().expect("nonempty") }
/// ```
///
/// ```compile_fail
/// use ito_domain::{PieceMap, PieceSlice};
/// fn first(map: PieceMap) -> PieceSlice { map.slices().next().expect("nonempty") }
/// fn unchecked(map: PieceMap) -> PieceSlice { PieceSlice(map) }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PieceSlice(PieceMap);

impl PieceSlice {
    /// Identity of the layout in which this piece index is meaningful.
    pub fn manifest_id(&self) -> ManifestId {
        self.0.file.manifest_id()
    }

    /// Identity of the only payload addressed by this slice.
    pub fn file_id(&self) -> FileId {
        self.0.file.file_id()
    }

    /// Zero-based index within the manifest.
    pub fn piece_index(&self) -> u64 {
        self.0.absolute.start() / self.0.file.piece_length()
    }

    fn piece_start(&self) -> u64 {
        let start = self.0.absolute.start();
        start - start % self.0.file.piece_length()
    }

    /// Actual length of the whole piece, accounting for a short final piece.
    pub fn piece_length(&self) -> u64 {
        let available = self.0.file.total_bytes() - self.piece_start();
        available.min(self.0.file.piece_length())
    }

    /// Destination interval relative to the start of the payload.
    pub fn file_range(&self) -> ByteRange {
        self.0.file_range()
    }

    /// Source interval relative to the start of this piece.
    pub fn piece_range(&self) -> ByteRange {
        self.0.absolute.relative_to(self.piece_start())
    }
}
