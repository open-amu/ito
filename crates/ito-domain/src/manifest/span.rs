//! Access to file coordinates requires resolving a payload identity in a
//! validated layout. Padding has no file span.

use super::{DomainError, FileId, FileManifest, ManifestId};

impl FileManifest {
    /// Map an identity in this manifest. Unknown IDs require a fresh mapping.
    pub fn file(&self, file_id: FileId) -> Result<FileSpan, DomainError> {
        let &index = self
            .layout
            .indices
            .get(&file_id.get())
            .ok_or(DomainError::ManifestChanged)?;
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
