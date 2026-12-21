//! A read can address only bytes inside its payload. Piece boundaries are
//! computed in the full manifest, including adjacent files and padding.

mod pieces;

use crate::TransitionError;
pub use pieces::{PieceMap, PieceSlice};

/// A nonempty half-open interval `[start, end)` in one byte coordinate system.
///
/// ```
/// use ito_domain::ByteRange;
/// let range = ByteRange::new(7, 10).expect("nonempty");
/// assert_eq!(range.length(), 3);
/// ```
///
/// ```compile_fail
/// use ito_domain::ByteRange;
/// let range = ByteRange::new(7, 10).expect("nonempty");
/// assert_eq!(range.length(), 3);
/// fn forge(range: &mut ByteRange) { range.end = range.start(); }
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ByteRange {
    start: u64,
    end: u64,
}

impl ByteRange {
    /// Reject reversed or empty intervals before requesting any pieces.
    pub fn new(start: u64, end: u64) -> Result<Self, TransitionError> {
        if start >= end {
            return Err(TransitionError::InvalidRange);
        }
        Ok(Self { start, end })
    }

    /// Reject a length whose exclusive endpoint would wrap.
    pub fn from_offset(offset: u64, length: u64) -> Result<Self, TransitionError> {
        let end = offset
            .checked_add(length)
            .ok_or(TransitionError::RangeOverflow)?;
        Self::new(offset, end)
    }

    /// Decode a signed offset and length. Both endpoints must fit in `i64`.
    pub fn from_signed(offset: i64, length: i64) -> Result<Self, TransitionError> {
        let offset = u64::try_from(offset).map_err(|_| TransitionError::InvalidRange)?;
        let length = u64::try_from(length).map_err(|_| TransitionError::InvalidRange)?;
        let range = Self::from_offset(offset, length)?;
        i64::try_from(range.end).map_err(|_| TransitionError::RangeOverflow)?;
        Ok(range)
    }

    /// First included byte.
    pub const fn start(self) -> u64 {
        self.start
    }

    /// First excluded byte.
    pub const fn end(self) -> u64 {
        self.end
    }

    /// Number of addressed bytes.
    pub const fn length(self) -> u64 {
        self.end - self.start
    }

    fn relative_to(self, origin: u64) -> Self {
        Self {
            start: self.start - origin,
            end: self.end - origin,
        }
    }
}

#[cfg(test)]
mod tests;
