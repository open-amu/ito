//! The first call fixes an allocation bound. Only the second call carries
//! possession evidence, captured in a single session turn.

use super::{MAX_PIECE, NativeError, Torrent, limit, status};

const MAX_PIECES: usize = include!("../../../../../limits/bt_piece_count.inc");

// SAFETY: Matches ito_lt.h. Both operations return synchronously and
// never retain input or output addresses, including on an exception.
unsafe extern "C" {
    fn ito_lt_torrent_capture(
        session: u64,
        candidates: *mut u8,
        capacity: u32,
        count: *mut u32,
    ) -> u32;
    fn ito_lt_torrent_restart_ready(session: u64, piece: u32, available: *mut u32) -> u32;
    fn ito_lt_torrent_restart_piece(session: u64, index: u32, data: *const u8, length: u32) -> u32;
}

fn size(count: u32) -> Result<usize, NativeError> {
    let count = count as usize;
    if !(1..=MAX_PIECES).contains(&count) {
        return Err(NativeError::Protocol);
    }
    Ok(count)
}

fn decode(count: u32, flags: &[u8]) -> Result<Vec<bool>, NativeError> {
    if size(count)? != flags.len() {
        return Err(NativeError::Protocol);
    }
    // A fallible iterator can lose its size hint and grow the vector past
    // the picker width reserved by the caller.
    let mut verified = Vec::with_capacity(flags.len());
    for &bit in flags {
        verified.push(super::flag(bit.into())?);
    }
    Ok(verified)
}

impl Torrent {
    pub(crate) fn capture(&mut self) -> Result<Vec<bool>, NativeError> {
        let mut capacity = 0;
        // SAFETY: Null and zero request only a count, using a unique aligned output.
        status(unsafe {
            ito_lt_torrent_capture(self.0.get(), core::ptr::null_mut(), 0, &mut capacity)
        })?;
        let mut flags = vec![u8::MAX; size(capacity)?];
        let mut count = 0;
        // SAFETY: Disjoint output buffers remain writable for the whole call.
        status(unsafe {
            ito_lt_torrent_capture(self.0.get(), flags.as_mut_ptr(), capacity, &mut count)
        })?;
        decode(count, &flags)
    }

    pub(crate) fn restart_ready(&mut self, index: u32) -> Result<bool, NativeError> {
        let mut raw = u32::MAX;
        // SAFETY: The sole output is a unique aligned local valid for this call.
        status(unsafe { ito_lt_torrent_restart_ready(self.0.get(), index, &mut raw) })?;
        super::flag(raw)
    }

    pub(crate) fn restart_piece(&mut self, index: u32, data: &[u8]) -> Result<(), NativeError> {
        let n = limit(data.len(), MAX_PIECE)?;
        // SAFETY: Exactly n initialized bytes remain readable through the copy.
        status(unsafe { ito_lt_torrent_restart_piece(self.0.get(), index, data.as_ptr(), n) })
    }
}

#[cfg(test)]
mod tests;
