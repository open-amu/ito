//! A slot must denote the same file before registration and after native
//! readback, even when padding consumes a slot without receiving an ID.

use ito_domain::{FileId, FileManifest, LayoutEntry, ManifestId};
use ito_lt_sys::{TorrentFile, TorrentHashes};
use ito_ports::sources::{ContentId, SourceError};

pub(crate) fn content_id(hashes: TorrentHashes) -> ContentId {
    match hashes {
        TorrentHashes::V1(v1) => ContentId::V1(v1),
        TorrentHashes::V2(v2) => ContentId::V2(v2),
        TorrentHashes::Hybrid { v1, v2 } => ContentId::Hybrid { v1, v2 },
    }
}

pub(super) fn file_id(slot: usize) -> Result<FileId, SourceError> {
    u64::try_from(slot)
        .ok()
        .and_then(|index| index.checked_add(1))
        .and_then(FileId::new)
        .ok_or(SourceError::Invalid)
}

pub(crate) fn layout(
    manifest: ManifestId,
    piece_length: u32,
    files: &[TorrentFile],
) -> Result<FileManifest, SourceError> {
    let entries = files
        .iter()
        .enumerate()
        .map(|(slot, file)| {
            let bytes = file.bytes;
            if file.padding {
                return Ok(LayoutEntry::Padding { bytes });
            }
            Ok(LayoutEntry::Payload {
                file_id: file_id(slot)?,
                bytes,
            })
        })
        .collect::<Result<Vec<_>, SourceError>>()?;
    FileManifest::new(manifest, piece_length.into(), &entries).map_err(|_| SourceError::Invalid)
}
