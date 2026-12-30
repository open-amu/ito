//! Hold only authenticated digests for a writerless reader. Identical files
//! share their layer and use independent coordinates in native slot order.

use ito_domain::FileManifest;
use ito_lt_sys::{Bencode, NativeError, TorrentFile, V2Piece, inspect_metainfo, verify_piece};
use ito_ports::{
    playback::PieceVerifier,
    sources::{ContentId, MetainfoBytes},
    store::StoreFailure::{self, Corrupt, OutOfRange},
};
use std::{collections::BTreeMap, sync::Arc};

type Layer = Arc<[[u8; 32]]>;

struct FileLayer {
    offset: u64,
    bytes: u64,
    hashes: Layer,
}

/// One playback worker owns this table until its last direct read closes.
/// Digest bytes fit in the 4 MiB envelope. At most one index record per
/// native slot. Neither possession nor a file lease follows from parsing.
///
/// ```
/// use ito_libtorrent::sources::PieceHashes;
/// use ito_ports::playback::PieceVerifier;
/// fn check(hashes: &PieceHashes, bytes: &[u8]) { let _ = hashes.verify(0, bytes); }
/// ```
/// ```compile_fail
/// use ito_libtorrent::sources::PieceHashes;
/// fn replace(hashes: &mut PieceHashes) { hashes.width = 0; }
/// ```
pub struct PieceHashes {
    width: u64,
    total: u64,
    v1: Box<[[u8; 20]]>,
    v2: Box<[FileLayer]>,
}

impl PieceVerifier for PieceHashes {
    fn from_metainfo(bytes: &MetainfoBytes, manifest: &FileManifest) -> Result<Self, StoreFailure> {
        let input = bytes.bytes();
        let parsed = inspect_metainfo(input).map_err(|error| match error {
            NativeError::Invalid => Corrupt,
            _ => StoreFailure::Unavailable,
        })?;
        let content = bytes.content_id();
        if super::content_id(parsed.hashes) != content
            || !parsed.has_required_piece_layers
            || super::layout(manifest.manifest_id(), parsed.piece_length, &parsed.files)
                .map_err(|_| Corrupt)?
                != *manifest
        {
            return Err(Corrupt);
        }
        let root = Bencode::parse(input).map_err(|_| Corrupt)?;
        let width = manifest.piece_length();
        let v1 = match content {
            ContentId::V1(_) | ContentId::Hybrid { .. } => {
                let info = field(root, b"info").ok_or(Corrupt)?;
                let pieces = field(info, b"pieces")
                    .and_then(Bencode::bytes)
                    .ok_or(Corrupt)?;
                let (hashes, rest) = pieces.as_chunks::<20>();
                if !rest.is_empty() || hashes.len() as u64 != manifest.piece_count() {
                    return Err(Corrupt);
                }
                hashes.into()
            }
            ContentId::V2(_) => Box::default(),
        };
        let v2 = match content {
            ContentId::V2(_) | ContentId::Hybrid { .. } => {
                layers(root, width, &parsed.files, &parsed.v2_roots)?
            }
            ContentId::V1(_) => Box::default(),
        };
        Ok(Self {
            width,
            total: manifest.total_bytes(),
            v1,
            v2,
        })
    }

    fn verify(&self, piece: u32, bytes: &[u8]) -> Result<(), StoreFailure> {
        let offset = u64::from(piece).checked_mul(self.width).ok_or(OutOfRange)?;
        let length = self
            .total
            .checked_sub(offset)
            .ok_or(OutOfRange)?
            .min(self.width);
        if length == 0 || bytes.len() as u64 != length {
            return Err(OutOfRange);
        }
        let v1 = self.v1.get(piece as usize).copied();
        let v2 = if self.v2.is_empty() {
            None
        } else {
            let end = self.v2.partition_point(|file| file.offset <= offset);
            let file = self.v2[..end].last().ok_or(Corrupt)?;
            let local = offset - file.offset;
            let payload = file.bytes.checked_sub(local).ok_or(Corrupt)?.min(length);
            let index = usize::try_from(local / self.width).map_err(|_| Corrupt)?;
            Some(V2Piece {
                root: *file.hashes.get(index).ok_or(Corrupt)?,
                payload: u32::try_from(payload).map_err(|_| Corrupt)?,
                width: u32::try_from(file.bytes.min(self.width)).map_err(|_| Corrupt)?,
            })
        };
        verify_piece(bytes, v1, v2).map_err(|error| match error {
            NativeError::PieceRecheckRequired => {
                StoreFailure::PieceRecheckRequired { piece_index: piece }
            }
            NativeError::Invalid => Corrupt,
            _ => StoreFailure::Unavailable,
        })
    }
}

fn field<'a>(value: Bencode<'a>, key: &[u8]) -> Option<Bencode<'a>> {
    value
        .dictionary()?
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value)
}

fn layers(
    root: Bencode<'_>,
    width: u64,
    files: &[TorrentFile],
    roots: &[[u8; 32]],
) -> Result<Box<[FileLayer]>, StoreFailure> {
    if files.len() != roots.len() {
        return Err(Corrupt);
    }
    let mut layers = BTreeMap::<[u8; 32], Layer>::new();
    if let Some(table) = field(root, b"piece layers") {
        for (key, data) in table.dictionary().ok_or(Corrupt)? {
            let (hashes, rest) = data.bytes().ok_or(Corrupt)?.as_chunks::<32>();
            if !rest.is_empty() || layers.len() == files.len() {
                return Err(Corrupt);
            }
            layers.insert(key.try_into().map_err(|_| Corrupt)?, hashes.into());
        }
    }
    let mut result = Vec::with_capacity(files.len());
    let mut offset = 0_u64;
    for (file, root) in files.iter().zip(roots) {
        let bytes = file.bytes;
        if !file.padding && bytes != 0 {
            // A single piece may have no dictionary entry at all.
            let hashes: Layer = if bytes <= width {
                Arc::from([*root])
            } else {
                layers.get(root).ok_or(Corrupt)?.clone()
            };
            if !offset.is_multiple_of(width) || hashes.len() as u64 != bytes.div_ceil(width) {
                return Err(Corrupt);
            }
            result.push(FileLayer {
                offset,
                bytes,
                hashes,
            });
        }
        offset = offset.checked_add(bytes).ok_or(Corrupt)?;
    }
    if result.is_empty() {
        return Err(Corrupt);
    }
    Ok(result.into_boxed_slice())
}
