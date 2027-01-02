//! Hold only authenticated digests for a writerless reader. Identical files
//! share their layer and use independent coordinates in native slot order.

mod layers;
#[cfg(test)]
mod tests;

use super::field;
use ito_domain::FileManifest;
use ito_lt_sys::{Bencode, BlockProof, NativeError, V2Piece, inspect_metainfo, verify_piece};
use ito_ports::{
    playback::{PieceRead, PieceVerifier},
    sources::{ContentId, MetainfoBytes},
    store::StoreFailure::{self, Corrupt, OutOfRange},
};
use layers::{FileLayer, layers};

/// One playback worker owns this table until its last direct read closes.
/// Expected digests fit in the stored envelope. At most one index record per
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
    verified: Option<(u32, BlockProof)>,
}

impl PieceVerifier for PieceHashes {
    fn from_metainfo(bytes: &MetainfoBytes, manifest: &FileManifest) -> Result<Self, StoreFailure> {
        let input = bytes.bytes();
        let parsed = inspect_metainfo(&super::native_metadata(input.into()).ok_or(Corrupt)?)
            .map_err(|error| match error {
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
            verified: None,
        })
    }

    fn verify(&self, piece: u32, bytes: &[u8]) -> Result<(), StoreFailure> {
        let expected = self.expected(piece)?;
        if bytes.len() != expected.length {
            return Err(OutOfRange);
        }
        verify_piece(bytes, expected.v1, expected.v2).map_err(|error| failure(error, piece))
    }

    fn scan(&mut self, piece: u32, read: &mut PieceRead<'_>) -> Result<(), StoreFailure> {
        self.verified = None;
        let expected = self.expected(piece)?;
        let proof = stream(piece, read, |read| {
            BlockProof::scan(expected.length, expected.v1, expected.v2, read)
        })?;
        self.verified = Some((piece, proof));
        Ok(())
    }

    fn copy(
        &mut self,
        piece: u32,
        offset: u32,
        output: &mut [u8],
        read: &mut PieceRead<'_>,
    ) -> Result<(), StoreFailure> {
        let (original, mut proof) = self.verified.take().ok_or(StoreFailure::StalePlan)?;
        if original != piece {
            return Err(StoreFailure::StalePlan);
        }
        stream(piece, read, |read| proof.copy(offset, output, read))?;
        self.verified = Some((piece, proof));
        Ok(())
    }
}

struct Expected {
    length: usize,
    v1: Option<[u8; 20]>,
    v2: Option<V2Piece>,
}

impl PieceHashes {
    fn expected(&self, piece: u32) -> Result<Expected, StoreFailure> {
        let offset = u64::from(piece).checked_mul(self.width).ok_or(OutOfRange)?;
        let length = self
            .total
            .checked_sub(offset)
            .ok_or(OutOfRange)?
            .min(self.width);
        if length == 0 {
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
        Ok(Expected {
            length: usize::try_from(length).map_err(|_| OutOfRange)?,
            v1,
            v2,
        })
    }
}

fn stream<T>(
    piece: u32,
    read: &mut PieceRead<'_>,
    operation: impl FnOnce(&mut dyn FnMut(u32, &mut [u8]) -> bool) -> Result<T, NativeError>,
) -> Result<T, StoreFailure> {
    let mut interrupted = None;
    let result = operation(&mut |at, bytes| {
        interrupted = read(at, bytes).err();
        interrupted.is_none()
    });
    result.map_err(|error| interrupted.unwrap_or_else(|| failure(error, piece)))
}

fn failure(error: NativeError, piece: u32) -> StoreFailure {
    match error {
        NativeError::PieceRecheckRequired => {
            StoreFailure::PieceRecheckRequired { piece_index: piece }
        }
        NativeError::Invalid => Corrupt,
        _ => StoreFailure::Unavailable,
    }
}
