//! Preference uses canonical selection order, never the driver's slots.
//! Positions have meaning only with the exact selected membership.

use super::{FileId, MAX_TARGETS};
use crate::store::StoreFailure;
use alloc::vec::Vec;

const BYTES: usize = MAX_TARGETS.div_ceil(8);

/// A subset of the selected files to download first. Empty returns all
/// selected files to normal. A raw value grants no file access.
///
/// ```
/// use ito_ports::files::FilePreference;
/// assert_eq!(FilePreference::default().bytes(), [0; 32]);
/// ```
/// ```compile_fail
/// use ito_ports::files::FilePreference;
/// let priority = FilePreference([255;32]);
/// ```
#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub struct FilePreference([u8; BYTES]);

impl core::fmt::Debug for FilePreference {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("FilePreference")
    }
}

fn check(selected: &[FileId]) -> Result<(), StoreFailure> {
    if selected.len() > MAX_TARGETS {
        return Err(StoreFailure::OutOfRange);
    }
    if selected.is_empty()
        || selected
            .windows(2)
            .any(|pair| pair[0].get() >= pair[1].get())
    {
        return Err(StoreFailure::InvalidPlan);
    }
    Ok(())
}

impl FilePreference {
    /// Validate all names against the current sorted selection. The order
    /// of the requested IDs does not matter, duplicates are refused.
    pub fn new(selected: &[FileId], first: &[FileId]) -> Result<Self, StoreFailure> {
        check(selected)?;
        if first.len() > selected.len() {
            return Err(StoreFailure::InvalidPlan);
        }
        let mut bits = Self::default();
        for file in first {
            let index = selected
                .binary_search_by_key(&file.get(), |id| id.get())
                .map_err(|_| StoreFailure::InvalidPlan)?;
            let mask = 1 << (index % 8);
            let byte = &mut bits.0[index / 8];
            if *byte & mask != 0 {
                return Err(StoreFailure::InvalidPlan);
            }
            *byte |= mask;
        }
        Ok(bits)
    }

    /// Resolve and check all bits, including those beyond the selection.
    pub fn files(self, selected: &[FileId]) -> Result<Vec<FileId>, StoreFailure> {
        check(selected)?;
        let mut files = Vec::new();
        for (byte, mut remaining) in self.0.into_iter().enumerate() {
            while remaining != 0 {
                let offset = byte * 8 + remaining.trailing_zeros() as usize;
                files.push(*selected.get(offset).ok_or(StoreFailure::InvalidPlan)?);
                remaining &= remaining - 1;
            }
        }
        Ok(files)
    }

    /// Stable little-endian membership bits, oldest position first.
    pub const fn bytes(self) -> [u8; BYTES] {
        self.0
    }

    /// Restore raw storage. Resolve with [Self::files] before use.
    pub const fn from_bytes(bytes: [u8; BYTES]) -> Self {
        Self(bytes)
    }
}
