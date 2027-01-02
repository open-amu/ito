//! Preference uses canonical selection order, never the driver's slots.
//! Positions have meaning only with the exact selected membership.

use super::FileId;
use crate::store::StoreFailure;
use alloc::{sync::Arc, vec, vec::Vec};

// Preserve the canonical initial operand. Larger values end exactly
// at their highest set byte, independent of unpreferred trailing files.
const PREFIX: usize = 32;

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
#[derive(Clone, Default, Eq, PartialEq)]
pub struct FilePreference(Option<Arc<[u8]>>);

impl core::fmt::Debug for FilePreference {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("FilePreference")
    }
}

fn check(selected: &[FileId]) -> Result<(), StoreFailure> {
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
        if first.is_empty() {
            return Ok(Self::default());
        }
        let mut bits = vec![0_u8; PREFIX];
        for file in first {
            let index = selected
                .binary_search_by_key(&file.get(), |id| id.get())
                .map_err(|_| StoreFailure::InvalidPlan)?;
            let mask = 1 << (index % 8);
            if bits.len() <= index / 8 {
                bits.resize(index / 8 + 1, 0);
            }
            let byte = &mut bits[index / 8];
            if *byte & mask != 0 {
                return Err(StoreFailure::InvalidPlan);
            }
            *byte |= mask;
        }
        Ok(Self(Some(bits.into())))
    }

    /// Resolve and check all bits, including those beyond the selection.
    pub fn files(&self, selected: &[FileId]) -> Result<Vec<FileId>, StoreFailure> {
        check(selected)?;
        let data = self.bytes();
        if data.len() < PREFIX || (data.len() > PREFIX && data.last() == Some(&0)) {
            return Err(StoreFailure::InvalidPlan);
        }
        let mut files = Vec::new();
        for (byte, mut remaining) in data.iter().copied().enumerate() {
            while remaining != 0 {
                let offset = byte * 8 + remaining.trailing_zeros() as usize;
                files.push(*selected.get(offset).ok_or(StoreFailure::InvalidPlan)?);
                remaining &= remaining - 1;
            }
        }
        Ok(files)
    }

    /// Stable little-endian membership bits, oldest position first.
    pub fn bytes(&self) -> &[u8] {
        self.0.as_deref().unwrap_or(&[0; PREFIX])
    }

    /// Restore raw storage. Resolve with [Self::files] before use.
    pub fn from_bytes(bytes: impl AsRef<[u8]>) -> Self {
        let bytes = bytes.as_ref();
        Self((bytes != [0; PREFIX]).then(|| Arc::from(bytes)))
    }
}
