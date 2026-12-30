//! A seal and a live picker measure the same distinct logical pieces.
//! Selected file lengths alone omit shared boundaries and padding.

use super::{Completion, ConfirmedSelection, Selection, SelectionVersion};
use crate::{ByteRange, DomainError, FileId, ManifestId, PieceMap};
use alloc::{sync::Arc, vec, vec::Vec};

/// Coverage of one selected payload, excluding adjacent data and padding.
/// It describes an observation and never authorizes a read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileProgress {
    /// One of the effective selection's canonical file identities.
    pub file_id: FileId,
    /// Payload bytes in verified pieces. None means no applicable sample.
    pub verified_bytes: Option<u64>,
}

/// A verdict and the coverage of its selection from one bitmap. This
/// historical observation never authorizes a read.
///
/// ```
/// use ito_domain::{Completion, SelectionProgress};
/// let value = SelectionProgress::new(Completion::Incomplete, 3, 7).expect("consistent");
/// assert_eq!(value.verified_bytes(), 3);
/// ```
///
/// ```compile_fail
/// use ito_domain::{Completion, SelectionProgress};
/// let mut value = SelectionProgress::new(Completion::Incomplete, 3, 7).expect("consistent");
/// value.verified_bytes = 7;
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SelectionProgress {
    completion: Completion,
    verified_bytes: u64,
    wanted_bytes: u64,
}

impl SelectionProgress {
    /// Reject contradictory counts, including an incomplete empty selection.
    /// Only the original bitmap can distinguish wanted from full completion.
    pub fn new(
        completion: Completion,
        verified_bytes: u64,
        wanted_bytes: u64,
    ) -> Result<Self, DomainError> {
        if verified_bytes > wanted_bytes
            || completion.wanted_complete() != (verified_bytes == wanted_bytes)
        {
            return Err(DomainError::InvalidSelection);
        }
        Ok(Self {
            completion,
            verified_bytes,
            wanted_bytes,
        })
    }

    /// Completion for this selection and the full manifest.
    pub const fn completion(self) -> Completion {
        self.completion
    }

    /// Verified logical bytes in the selected pieces.
    pub const fn verified_bytes(self) -> u64 {
        self.verified_bytes
    }

    /// Logical bytes in all selected pieces, including their padding.
    pub const fn wanted_bytes(self) -> u64 {
        self.wanted_bytes
    }
}

impl Selection {
    /// Report selected files in ID order, including empty ones. Pass the
    /// filtered bitmap from this exact choice or None for membership alone.
    pub fn file_progress(
        &self,
        verified: Option<&[bool]>,
    ) -> Result<Arc<[FileProgress]>, DomainError> {
        if verified.is_some_and(|bits| bits.len() as u64 != self.manifest.piece_count()) {
            return Err(DomainError::UnconfirmedSelection);
        }
        let mut rows = Vec::with_capacity(self.files().len());
        for &file_id in self.files() {
            let verified_bytes = verified
                .map(|bits| {
                    let file = self.manifest.file(file_id)?;
                    if file.length() == 0 {
                        return Ok(0);
                    }
                    let map = PieceMap::new(file, ByteRange::new(0, file.length())?)?;
                    map.slices().try_fold(0_u64, |total, slice| {
                        // Every index fits the checked bitmap length.
                        if bits[slice.piece_index() as usize] {
                            total
                                .checked_add(slice.file_range().length())
                                .ok_or(DomainError::RangeOverflow)
                        } else {
                            Ok(total)
                        }
                    })
                })
                .transpose()?;
            rows.push(FileProgress {
                file_id,
                verified_bytes,
            });
        }
        Ok(rows.into())
    }

    /// Mark each distinct requested piece once. Bound the allocation by
    /// the caller's bitmap budget before expanding file ranges.
    pub fn wanted_pieces(&self, limit: usize) -> Result<Vec<bool>, DomainError> {
        let count = usize::try_from(self.manifest.piece_count())
            .ok()
            .filter(|&n| n <= limit)
            .ok_or(DomainError::RangeOverflow)?;
        let mut wanted = vec![false; count];
        for &file_id in self.files() {
            let file = self.manifest.file(file_id)?;
            if file.length() != 0 {
                let map = PieceMap::new(file, ByteRange::new(0, file.length())?)?;
                let range = map.piece_indices();
                // Every index fits the checked piece count.
                wanted[range.start as usize..range.end as usize].fill(true);
            }
        }
        Ok(wanted)
    }

    /// Count candidate bytes from a cursor in a manifest-sized bitmap.
    pub fn total(&self, pieces: &[bool], start: usize) -> Result<u64, DomainError> {
        if self.manifest.piece_count() != pieces.len() as u64 || start > pieces.len() {
            return Err(DomainError::RangeOverflow);
        }
        let Some((last, rest)) = pieces[start..].split_last() else {
            return Ok(0);
        };
        // Multiplying by the nominal width of the short tail could overflow.
        let tail = if *last {
            self.logical_bytes(
                u32::try_from(pieces.len() - 1).map_err(|_| DomainError::RangeOverflow)?,
            )?
        } else {
            0
        };
        let count = rest.iter().filter(|&&bit| bit).count() as u64;
        count
            .checked_mul(self.manifest.piece_length())
            .and_then(|bytes| bytes.checked_add(tail))
            .ok_or(DomainError::RangeOverflow)
    }

    /// Logical length of one candidate. Only the last piece may be shorter.
    pub fn logical_bytes(&self, piece: u32) -> Result<u64, DomainError> {
        let width = self.manifest.piece_length();
        let offset = u64::from(piece)
            .checked_mul(width)
            .ok_or(DomainError::RangeOverflow)?;
        self.manifest
            .total_bytes()
            .checked_sub(offset)
            .filter(|remaining| *remaining > 0)
            .map(|remaining| remaining.min(width))
            .ok_or(DomainError::RangeOverflow)
    }
}

impl ConfirmedSelection<'_> {
    /// Measure a full bitmap for the current selection. A piece shared
    /// with another file always counts in full, including padding.
    pub fn progress(
        &self,
        manifest_id: ManifestId,
        observed: SelectionVersion,
        verified: &[bool],
    ) -> Result<SelectionProgress, DomainError> {
        let choice = self.selection();
        choice.check_request(manifest_id, observed)?;
        if choice.manifest.piece_count() != verified.len() as u64 {
            return Err(DomainError::UnconfirmedSelection);
        }
        let selected = choice.wanted_pieces(verified.len())?;
        let mut bytes = 0_u64;
        let mut wanted = 0_u64;
        let mut all = true;
        for (index, (required, &present)) in selected.into_iter().zip(verified).enumerate() {
            all &= present;
            if required {
                let piece = u32::try_from(index).map_err(|_| DomainError::RangeOverflow)?;
                let length = choice.logical_bytes(piece)?;
                wanted = wanted
                    .checked_add(length)
                    .ok_or(DomainError::RangeOverflow)?;
                if present {
                    bytes = bytes
                        .checked_add(length)
                        .ok_or(DomainError::RangeOverflow)?;
                }
            }
        }
        let completion = if all {
            Completion::AllVerified
        } else if bytes == wanted {
            Completion::WantedOnly
        } else {
            Completion::Incomplete
        };
        SelectionProgress::new(completion, bytes, wanted)
    }
}
