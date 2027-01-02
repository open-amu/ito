//! A session-free parse can describe content and file order. It never
//! grants a writer, proves possession or sets file priorities.

use super::{NativeError, TorrentFile, layout::decode_files};
use crate::ffi::torrent;

/// Full hashes of the original encoded info dictionary. A hybrid carries
/// both hashes regardless of which protocol a tracker might use.
pub enum TorrentHashes {
    /// Original v1 info-hash.
    V1([u8; 20]),
    /// Full v2 info-hash, never a truncated tracker topic.
    V2([u8; 32]),
    /// Both versions refer to the same original bytes.
    Hybrid {
        /// Complete v1 digest.
        v1: [u8; 20],
        /// Complete v2 digest.
        v2: [u8; 32],
    },
}

/// Layout copied before admission. No session state or access rights.
pub struct TorrentMetainfo {
    /// All supported identities of this info dictionary.
    pub hashes: TorrentHashes,
    /// Every required v2 piece layer matches the file root.
    pub has_required_piece_layers: bool,
    /// Width in bytes used to interpret the ordered files.
    pub piece_length: u32,
    /// Includes synthetic padding slots. All priorities are disabled.
    pub files: Vec<TorrentFile>,
    /// File roots in the same native slot order. Empty on v1 torrents.
    /// A padding slot or empty file has no data and a zero root.
    pub v2_roots: Vec<[u8; 32]>,
}

/// Validate routing-free metainfo and copy the native layout.
/// This synchronous call starts no session. Missing v2 piece layers do not
/// affect identity but may prevent offline loading by [super::TorrentSlot].
pub fn inspect_metainfo(input: &[u8]) -> Result<TorrentMetainfo, NativeError> {
    let count = super::file_count(torrent::inspect_metainfo(input, &mut [])?.file_count)?;
    let mut slots = vec![torrent::MetainfoFile::default(); count];
    let raw = torrent::inspect_metainfo(input, &mut slots)?;
    if raw.file_count as usize != slots.len() {
        return Err(NativeError::Protocol);
    }
    let records: Vec<_> = slots.iter().map(|slot| slot.file).collect();
    let files = decode_files(raw.piece_length, raw.file_count, &records)?;
    if files.iter().any(|file| file.enabled) {
        return Err(NativeError::Protocol);
    }
    // Pinned libtorrent represents an absent hash with an all-zero field.
    let hashes = match (raw.v1 != [0; 20], raw.v2 != [0; 32]) {
        (true, true) => TorrentHashes::Hybrid {
            v1: raw.v1,
            v2: raw.v2,
        },
        (true, false) => TorrentHashes::V1(raw.v1),
        (false, true) => TorrentHashes::V2(raw.v2),
        (false, false) => return Err(NativeError::Protocol),
    };
    Ok(TorrentMetainfo {
        hashes,
        has_required_piece_layers: torrent::flag(raw.has_required_piece_layers)?,
        piece_length: raw.piece_length,
        files,
        v2_roots: if raw.v2 == [0; 32] {
            Vec::new()
        } else {
            slots.iter().map(|slot| slot.root).collect()
        },
    })
}

/// Expected root of the piece's block tree, excluding any synthetic bytes.
#[derive(Clone, Copy)]
pub struct V2Piece {
    /// From a verified piece layer or a single-piece file's own root.
    pub root: [u8; 32],
    /// Actual file bytes present in this piece.
    pub payload: u32,
    /// Smaller of file length and nominal piece length.
    pub width: u32,
}

/// Compare a whole logical piece against the supplied digests without a
/// session. The caller must authenticate the digests and check the index
/// and exact length first. Supply both digests for hybrid content.
pub fn verify_piece(
    bytes: &[u8],
    v1: Option<[u8; 20]>,
    v2: Option<V2Piece>,
) -> Result<(), NativeError> {
    torrent::verify_piece(bytes, v1, v2)
}
