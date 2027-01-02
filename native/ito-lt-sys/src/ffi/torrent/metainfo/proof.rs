//! The bridge borrows one host callback for the duration of a synchronous
//! pass. Only authenticated digests survive the call, owned by Rust.

use super::{MAX_PIECE, NativeError, PieceHashes, expectation, limit, piece_status};
use crate::{MAX_READ_BYTES, V2Piece, check_abi, ffi::torrent::MAX_TRANSFER};
use core::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};

type Read = unsafe extern "C" fn(*mut c_void, u32, *mut u8, u32) -> u32;

// SAFETY: Mirror ito_lt.h. The two calls synchronously invoke read on
// this thread only. Neither the callback nor any pointer is retained.
unsafe extern "C" {
    fn ito_lt_torrent_scan_piece(
        expected: *const PieceHashes,
        length: u32,
        read: Read,
        context: *mut c_void,
        leaves: *mut u8,
        count: u32,
    ) -> u32;
    fn ito_lt_torrent_copy_piece(
        length: u32,
        payload: u32,
        leaves: *const u8,
        count: u32,
        read: Read,
        context: *mut c_void,
        offset: u32,
        output: *mut u8,
        size: u32,
    ) -> u32;
}

struct Reader<F> {
    read: F,
    panic: Option<Box<dyn core::any::Any + Send>>,
}

// SAFETY: The bridge receives this function paired with an exclusive
// borrow of the same Reader<F>. Each call borrows an initialized native
// scratch slice disjoint from all caller buffers until it returns.
unsafe extern "C" fn receive<F: FnMut(u32, &mut [u8]) -> bool>(
    context: *mut c_void,
    offset: u32,
    data: *mut u8,
    length: u32,
) -> u32 {
    if context.is_null() || data.is_null() || !(1..=MAX_TRANSFER).contains(&(length as usize)) {
        return 0;
    }
    // SAFETY: The caller holds this context exclusively for this call.
    let reader = unsafe { &mut *context.cast::<Reader<F>>() };
    // SAFETY: The native vector is initialized and live during receive.
    let buffer = unsafe { std::slice::from_raw_parts_mut(data, length as usize) };
    match catch_unwind(AssertUnwindSafe(|| (reader.read)(offset, buffer))) {
        Ok(success) => success.into(),
        Err(payload) => {
            // Drop a possibly panicking payload only after returning to Rust.
            reader.panic = Some(payload);
            0
        }
    }
}

/// One authenticated piece on the caller's original pins. Keep only
/// one set of 32-byte digests per active owner. Drop on a mapping change.
///
/// ```
/// use ito_lt_sys::BlockProof;
/// fn discard(proof: BlockProof) { drop(proof); }
/// ```
/// ```compile_fail
/// use ito_lt_sys::BlockProof;
/// fn forge(proof: &mut BlockProof) { proof.leaves.clear(); }
/// ```
pub struct BlockProof {
    length: u32,
    payload: u32,
    leaves: Box<[[u8; 32]]>,
}

impl BlockProof {
    /// Match the entire piece, including any virtual padding. Supply
    /// authenticated expectations for all applicable formats. Fill every
    /// requested byte at the piece-relative offset, or return false.
    pub fn scan<F: FnMut(u32, &mut [u8]) -> bool>(
        length: usize,
        v1: Option<[u8; 20]>,
        v2: Option<V2Piece>,
        read: F,
    ) -> Result<Self, NativeError> {
        check_abi()?;
        let length = limit(length, MAX_PIECE)?;
        let expected = expectation(v1, v2)?;
        let payload = expected.payload;
        if payload > length {
            return Err(NativeError::Invalid);
        }
        let count = if payload == 0 { length } else { payload }.div_ceil(1 << 14);
        let mut leaves = vec![[0; 32]; count as usize].into_boxed_slice();
        let mut reader = Reader { read, panic: None };
        // SAFETY: This invocation alone holds the exclusive reader and the
        // exact digest array. A failed scan never publishes its output.
        piece_status(unsafe {
            ito_lt_torrent_scan_piece(
                &expected,
                length,
                receive::<F>,
                (&raw mut reader).cast(),
                leaves.as_mut_ptr().cast(),
                count,
            )
        })?;
        Ok(Self {
            length,
            payload,
            leaves,
        })
    }

    /// Reread each complete overlapping block before copying to output.
    /// A failed read or comparison consumes the proof without publication.
    pub fn copy<F: FnMut(u32, &mut [u8]) -> bool>(
        &mut self,
        offset: u32,
        output: &mut [u8],
        read: F,
    ) -> Result<(), NativeError> {
        if self.leaves.is_empty() {
            return Err(NativeError::Stale);
        }
        let size = limit(output.len(), MAX_READ_BYTES)?;
        if offset.checked_add(size).is_none_or(|end| end > self.length) {
            return Err(NativeError::Invalid);
        }
        let mut reader = Reader { read, panic: None };
        // SAFETY: The digests are private to this proof, and the exclusive
        // output is disjoint from those digests and from the reader.
        let result = piece_status(unsafe {
            ito_lt_torrent_copy_piece(
                self.length,
                self.payload,
                self.leaves.as_ptr().cast(),
                self.leaves.len() as u32,
                receive::<F>,
                (&raw mut reader).cast(),
                offset,
                output.as_mut_ptr(),
                size,
            )
        });
        if result.is_err() {
            self.leaves = Box::default();
        }
        result
    }
}
