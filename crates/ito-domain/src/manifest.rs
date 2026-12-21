//! Driver order determines offsets. A second, ordered index resolves payload
//! identities without using names or granting a selectable ID to padding.

use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};

use crate::{FileId, ManifestId, TransitionError};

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
    ) -> Result<Self, TransitionError> {
        if piece_length == 0 {
            return Err(TransitionError::InvalidManifest);
        }
        let mut indices = BTreeMap::new();
        let mut ends = Vec::with_capacity(entries.len());
        let mut offset = 0_u64;
        let mut has_payload = false;
        for (index, entry) in entries.iter().enumerate() {
            let bytes = match *entry {
                LayoutEntry::Payload { file_id, bytes } => {
                    if indices.insert(file_id.get(), index).is_some() {
                        return Err(TransitionError::InvalidManifest);
                    }
                    has_payload |= bytes != 0;
                    bytes
                }
                LayoutEntry::Padding { bytes: 0 } => return Err(TransitionError::InvalidManifest),
                LayoutEntry::Padding { bytes } => bytes,
            };
            offset = offset
                .checked_add(bytes)
                .ok_or(TransitionError::RangeOverflow)?;
            ends.push(offset);
        }
        if !has_payload {
            return Err(TransitionError::InvalidManifest);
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

    /// Map an identity in this manifest. Unknown IDs require a fresh mapping.
    pub fn file(&self, file_id: FileId) -> Result<FileSpan, TransitionError> {
        let &index = self
            .layout
            .indices
            .get(&file_id.get())
            .ok_or(TransitionError::ManifestChanged)?;
        let ends = &self.layout.ends;
        let offset = index.checked_sub(1).map_or(0, |previous| ends[previous]);
        Ok(FileSpan {
            file_id,
            manifest_id: self.manifest_id,
            driver_index: index,
            offset,
            length: ends[index] - offset,
            piece_length: self.piece_length,
            total_bytes: self.total_bytes(),
        })
    }
}

/// Coordinates of one payload in a checked layout. No file access is granted.
///
/// ```
/// use ito_domain::FileSpan;
/// fn offset(file: FileSpan) -> u64 { file.offset() }
/// ```
///
/// ```compile_fail
/// use ito_domain::FileSpan;
/// fn offset(file: FileSpan) -> u64 { file.offset() }
/// fn forge(file: &mut FileSpan) { file.offset = 0; }
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileSpan {
    manifest_id: ManifestId,
    file_id: FileId,
    driver_index: usize,
    offset: u64,
    length: u64,
    piece_length: u64,
    total_bytes: u64,
}

impl FileSpan {
    /// Scope of the file identity.
    pub const fn manifest_id(self) -> ManifestId {
        self.manifest_id
    }
    /// Stable payload identity.
    pub const fn file_id(self) -> FileId {
        self.file_id
    }
    /// Zero-based slot including preceding padding entries.
    pub const fn driver_index(self) -> usize {
        self.driver_index
    }
    /// Absolute starting byte.
    pub const fn offset(self) -> u64 {
        self.offset
    }
    /// Payload byte count, excluding adjacent padding.
    pub const fn length(self) -> u64 {
        self.length
    }
    /// Nominal piece length in bytes.
    pub const fn piece_length(self) -> u64 {
        self.piece_length
    }
    /// Logical length of the full content layout.
    pub const fn total_bytes(self) -> u64 {
        self.total_bytes
    }
}
