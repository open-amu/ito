//! Inspect canonical envelopes without reserving a worker or lending any
//! filename, tracker or borrowed buffer back to Rust.

use super::{File, MAX_PIECE, NativeError, limit, piece_status, status};
mod proof;
pub use proof::BlockProof;

#[derive(Default)]
#[repr(C)]
pub(crate) struct Metainfo {
    pub(crate) piece_length: u32,
    pub(crate) file_count: u32,
    pub(crate) v1: [u8; 20],
    pub(crate) v2: [u8; 32],
    pub(crate) has_required_piece_layers: u32,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub(crate) struct MetainfoFile {
    pub(crate) file: File,
    pub(crate) root: [u8; 32],
}

#[derive(Default)]
#[repr(C)]
struct PieceHashes {
    v1: [u8; 20],
    v2: [u8; 32],
    has_v1: u32,
    payload: u32,
    width: u32,
}

const _: () = {
    assert!(size_of::<Metainfo>() == 64);
    assert!(core::mem::offset_of!(Metainfo, v1) == 8);
    assert!(core::mem::offset_of!(Metainfo, v2) == 28);
    assert!(core::mem::offset_of!(Metainfo, has_required_piece_layers) == 60);
    assert!(size_of::<MetainfoFile>() == 48);
    assert!(core::mem::offset_of!(MetainfoFile, root) == 16);
    assert!(size_of::<PieceHashes>() == 64);
    assert!(core::mem::offset_of!(PieceHashes, v2) == 20);
    assert!(core::mem::offset_of!(PieceHashes, has_v1) == 52);
    assert!(core::mem::offset_of!(PieceHashes, payload) == 56);
    assert!(core::mem::offset_of!(PieceHashes, width) == 60);
};

// SAFETY: Integer records mirror ito_lt.h. No pointer escapes this call,
// and the bridge translates every exception into a failure status.
unsafe extern "C" {
    fn ito_lt_torrent_inspect_metainfo(
        meta: *const u8,
        length: u32,
        output: *mut Metainfo,
        files: *mut MetainfoFile,
        capacity: u32,
    ) -> u32;
    fn ito_lt_torrent_verify_piece(
        expected: *const PieceHashes,
        bytes: *const u8,
        length: u32,
    ) -> u32;
}

pub(crate) fn inspect_metainfo(
    input: &[u8],
    files: &mut [MetainfoFile],
) -> Result<Metainfo, NativeError> {
    super::check_abi()?;
    let length = limit(input.len(), super::MAX_META)?;
    let (buffer, capacity) = if files.is_empty() {
        if !crate::validate_metainfo(input) {
            return Err(NativeError::Invalid);
        }
        (core::ptr::null_mut(), 0)
    } else {
        (files.as_mut_ptr(), limit(files.len(), super::MAX_TOKENS)?)
    };
    let mut output = Metainfo::default();
    // SAFETY: Both sizes are exact, in bytes and slots respectively.
    // Exclusive borrows guarantee aligned, disjoint outputs through the copy.
    status(unsafe {
        ito_lt_torrent_inspect_metainfo(input.as_ptr(), length, &mut output, buffer, capacity)
    })?;
    Ok(output)
}

pub(crate) fn verify_piece(
    bytes: &[u8],
    v1: Option<[u8; 20]>,
    v2: Option<crate::V2Piece>,
) -> Result<(), NativeError> {
    super::check_abi()?;
    let length = limit(bytes.len(), MAX_PIECE)?;
    let expected = expectation(v1, v2)?;
    // SAFETY: The aligned expectation and initialized slice live until
    // the synchronous comparison returns. The bridge retains neither.
    piece_status(unsafe { ito_lt_torrent_verify_piece(&expected, bytes.as_ptr(), length) })
}

fn expectation(
    v1: Option<[u8; 20]>,
    v2: Option<crate::V2Piece>,
) -> Result<PieceHashes, NativeError> {
    let mut expected = PieceHashes::default();
    if let Some(hash) = v1 {
        expected.has_v1 = 1;
        expected.v1 = hash;
    }
    if let Some(piece) = v2 {
        if piece.payload == 0 {
            return Err(NativeError::Invalid);
        }
        expected.v2 = piece.root;
        expected.payload = piece.payload;
        expected.width = piece.width;
    }
    Ok(expected)
}
