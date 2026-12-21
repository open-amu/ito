//! Driver slot order is part of the permanent fingerprint. Store u64 lengths
//! and file identities losslessly, including values beyond SQLite INTEGER.

use crate::{Result, StoreError};
use ito_domain::{FileId, FileManifest, LayoutEntry, ManifestId};
use ito_ports::files::MAX_SLOTS;

pub(super) fn encode(manifest: &FileManifest) -> Vec<u8> {
    let mut bytes = manifest.piece_length().to_be_bytes().to_vec();
    for entry in manifest.entries() {
        let (file_id, length) = match entry {
            LayoutEntry::Padding { bytes } => (0, bytes),
            LayoutEntry::Payload { file_id, bytes } => (file_id.get(), bytes),
        };
        bytes.extend(file_id.to_be_bytes());
        bytes.extend(length.to_be_bytes());
    }
    bytes
}

fn number(raw: &[u8]) -> Result<u64> {
    Ok(u64::from_be_bytes(
        raw.try_into().map_err(|_| StoreError::Corrupt)?,
    ))
}

pub(super) fn decode(manifest_id: ManifestId, encoded: &[u8]) -> Result<FileManifest> {
    let (width, body) = encoded.split_at_checked(8).ok_or(StoreError::Corrupt)?;
    if !body.len().is_multiple_of(16) || body.len() / 16 > MAX_SLOTS {
        return Err(StoreError::Corrupt);
    }
    let mut entries = Vec::with_capacity(body.len() / 16);
    for slot in body.as_chunks::<16>().0 {
        let bytes = number(&slot[8..])?;
        entries.push(match FileId::new(number(&slot[..8])?) {
            Some(file_id) => LayoutEntry::Payload { file_id, bytes },
            None => LayoutEntry::Padding { bytes },
        });
    }
    FileManifest::new(manifest_id, number(width)?, &entries).map_err(|_| StoreError::Corrupt)
}
