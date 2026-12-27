//! A session-free parse can describe content and file order. It never
//! grants a writer, proves possession or sets file priorities.

use super::{File, MAX_FILES, NativeError, TorrentFile, layout::decode_files};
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
    /// Every v2 file spanning multiple pieces has its layer for offline loading.
    pub has_required_piece_layers: bool,
    /// Width in bytes used to interpret the ordered files.
    pub piece_length: u32,
    /// Includes synthetic padding slots. All priorities are disabled.
    pub files: Vec<TorrentFile>,
}

/// Validate up to 4 MiB of routing-free metainfo and copy the native layout.
/// This synchronous call starts no session. Missing v2 piece layers do not
/// affect identity but may prevent offline loading by [super::TorrentSlot].
pub fn inspect_metainfo(input: &[u8]) -> Result<TorrentMetainfo, NativeError> {
    let mut files = vec![File::default(); MAX_FILES];
    let raw = torrent::inspect_metainfo(input, &mut files)?;
    let files = decode_files(raw.piece_length, raw.file_count, &files)?;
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
    })
}
