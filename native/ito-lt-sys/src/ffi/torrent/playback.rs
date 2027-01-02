//! Probe a completed piece before allocating. No pointer outlives a call,
//! and only copying the exact reply consumes the native result.

use super::{NativeError, Torrent, flag, piece_status, status};

// SAFETY: All declarations match ito_lt.h. The bridge retains no Rust
// memory, catches exceptions and returns only integer status codes.
unsafe extern "C" {
    fn ito_lt_torrent_collect(session: u64, current: *mut u32) -> u32;
    fn ito_lt_torrent_request_read(
        session: u64,
        request: u64,
        piece: u32,
        start: u32,
        length: u32,
        deadline_ms: u32,
    ) -> u32;
    fn ito_lt_torrent_cancel_read(session: u64, request: u64) -> u32;
    fn ito_lt_torrent_poll_read(
        session: u64,
        request: u64,
        bytes: *mut u8,
        capacity: u32,
        length: *mut u32,
    ) -> u32;
}

impl Torrent {
    pub(crate) fn collect(&mut self) -> Result<bool, NativeError> {
        let mut current = u32::MAX;
        // SAFETY: Only this call can write the aligned local flag.
        status(unsafe { ito_lt_torrent_collect(self.0.get(), &mut current) })?;
        flag(current)
    }

    pub(crate) fn request_read(
        &mut self,
        request: u64,
        index: u32,
        start: u32,
        length: u32,
        deadline_ms: u32,
    ) -> Result<(), NativeError> {
        // SAFETY: Only checked numeric identities and a duration cross the ABI.
        status(unsafe {
            ito_lt_torrent_request_read(self.0.get(), request, index, start, length, deadline_ms)
        })
    }

    pub(crate) fn cancel_read(&mut self, request: u64) -> Result<(), NativeError> {
        // SAFETY: The native registry validates both integer identities.
        status(unsafe { ito_lt_torrent_cancel_read(self.0.get(), request) })
    }

    pub(crate) fn poll_read(&mut self, request: u64) -> Result<Option<Vec<u8>>, NativeError> {
        let mut length = u32::MAX;
        // SAFETY: A zero-capacity probe only writes the aligned length.
        piece_status(unsafe {
            ito_lt_torrent_poll_read(self.0.get(), request, core::ptr::null_mut(), 0, &mut length)
        })?;
        if length == 0 {
            return Ok(None);
        }
        if length as usize > crate::MAX_READ_BYTES {
            return Err(NativeError::Protocol);
        }
        // A reply is copied whole, so zeroing it first only costs a pass.
        let mut bytes = Vec::<u8>::with_capacity(length as usize);
        let mut copied = 0;
        // SAFETY: The allocation outlives the copy, is disjoint from
        // copied and has room for exactly length writable bytes.
        piece_status(unsafe {
            ito_lt_torrent_poll_read(
                self.0.get(),
                request,
                bytes.as_mut_ptr(),
                length,
                &mut copied,
            )
        })?;
        if copied != length {
            return Err(NativeError::Protocol);
        }
        // SAFETY: A successful poll writes all capacity bytes, the logical
        // piece and any synthetic padding, and reports that length.
        unsafe { bytes.set_len(length as usize) };
        Ok(Some(bytes))
    }
}
