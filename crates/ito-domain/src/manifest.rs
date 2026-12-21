//! Driver order determines offsets. A second, ordered index resolves payload
//! identities without using names or granting a selectable ID to padding.

use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};

use crate::{DomainError, FileId, ManifestId};

/// Untrusted entries in driver order, including alignment gaps.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayoutEntry {
    /// A user payload may be empty but must have a unique identity.
    Payload {
        /// Stable across reparses of this exact manifest.
        file_id: FileId,
        /// Logical length.
        bytes: u64,
    },
    /// Bytes in the torrent address space with no user-facing identity.
    Padding {
        /// Positive number of padding bytes.
        bytes: u64,
    },
}

#[derive(Debug, Eq, PartialEq)]
struct Layout {
    ends: Vec<u64>,
    // Keys are nonzero file identities. Values are zero-based backend indices.
    indices: BTreeMap<u64, usize>,
}

/// Validated layout. The caller binds its ID to the exact source and path
/// mapping before construction and must change it whenever that mapping changes.
///
/// ```
/// use ito_domain::FileManifest;
/// fn count(layout: &FileManifest) -> u64 { layout.total_bytes() }
/// ```
///
/// ```compile_fail
/// use ito_domain::FileManifest;
/// fn count(layout: &FileManifest) -> u64 { layout.total_bytes() }
/// fn forge(layout: &mut FileManifest) { layout.piece_length = 0; }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileManifest {
    manifest_id: ManifestId,
    piece_length: u64,
    layout: Arc<Layout>,
}

impl FileManifest {
    /// Validate the complete layout after the caller applies its metadata
    /// budget. At least one payload must contain bytes. Reject duplicate
    /// identities, empty padding and offset overflow.
    pub fn new(
        manifest_id: ManifestId,
        piece_length: u64,
        entries: &[LayoutEntry],
    ) -> Result<Self, DomainError> {
        if piece_length == 0 {
            return Err(DomainError::InvalidManifest);
        }
        let mut indices = BTreeMap::new();
        let mut ends = Vec::with_capacity(entries.len());
        let mut offset = 0_u64;
        let mut has_payload = false;
        for (index, entry) in entries.iter().enumerate() {
            let bytes = match *entry {
                LayoutEntry::Payload { file_id, bytes } => {
                    if indices.insert(file_id.get(), index).is_some() {
                        return Err(DomainError::InvalidManifest);
                    }
                    has_payload |= bytes != 0;
                    bytes
                }
                LayoutEntry::Padding { bytes: 0 } => return Err(DomainError::InvalidManifest),
                LayoutEntry::Padding { bytes } => bytes,
            };
            offset = offset
                .checked_add(bytes)
                .ok_or(DomainError::RangeOverflow)?;
            ends.push(offset);
        }
        if !has_payload {
            return Err(DomainError::InvalidManifest);
        }
        Ok(Self {
            manifest_id,
            piece_length,
            layout: Arc::new(Layout { ends, indices }),
        })
    }

    /// Identity of the immutable mapping used by commands and observations.
    pub const fn manifest_id(&self) -> ManifestId {
        self.manifest_id
    }

    /// Nominal piece width of this immutable layout.
    pub fn piece_length(&self) -> u64 {
        self.piece_length
    }

    /// Reconstruct the exact slot order, including zero-length payloads,
    /// for bounded interchange with a storage adapter.
    pub fn entries(&self) -> Vec<LayoutEntry> {
        let mut ids = alloc::vec![None;self.slot_count()];
        for (&file_id, &slot) in &self.layout.indices {
            ids[slot] = FileId::new(file_id);
        }
        let mut offset = 0;
        self.layout
            .ends
            .iter()
            .zip(ids)
            .map(|(&end, file)| {
                let bytes = end - offset;
                offset = end;
                match file {
                    Some(file_id) => LayoutEntry::Payload { file_id, bytes },
                    None => LayoutEntry::Padding { bytes },
                }
            })
            .collect()
    }

    /// Total logical length, including padding.
    pub fn total_bytes(&self) -> u64 {
        self.layout.ends.last().copied().unwrap_or_default()
    }

    /// Number of priority slots, including padding.
    pub fn slot_count(&self) -> usize {
        self.layout.ends.len()
    }

    /// Number of pieces, counting a short final piece exactly once.
    pub fn piece_count(&self) -> u64 {
        self.total_bytes().div_ceil(self.piece_length)
    }
}

mod span;
pub use span::FileSpan;
