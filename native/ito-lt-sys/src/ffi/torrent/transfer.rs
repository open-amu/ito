//! A single explicit loopback port never permits uploading. Reset and
//! recheck cannot admit new peer bytes while a selection is being replaced.

use super::{
    MAX_PIECE, MAX_QUEUE, NativeError, NonZeroU64, Torrent, check_abi, flag, limit, status,
};
use core::num::NonZeroU16;

// SAFETY: Declarations match ito_lt.h. Native code retains no buffer and
// returns status codes for all exceptions and invalid generations.
unsafe extern "C" {
    fn ito_lt_torrent_open_loopback(queue: u32, port: u32, session: *mut u64) -> u32;
    fn ito_lt_torrent_load_magnet(session: u64, magnet: *const u8, length: u32) -> u32;
    fn ito_lt_torrent_start(session: u64) -> u32;
    fn ito_lt_torrent_paused(session: u64, paused: *mut u32) -> u32;
    fn ito_lt_torrent_reset(session: u64) -> u32;
    fn ito_lt_torrent_recheck(session: u64, index: u32, data: *const u8, length: u32) -> u32;
}

impl Torrent {
    pub(crate) fn loopback(queue: usize, port: NonZeroU16) -> Result<Self, NativeError> {
        check_abi()?;
        let queue = limit(queue, MAX_QUEUE)?;
        let mut handle = 0;
        // SAFETY: Unique aligned output slot is writable for the entire call.
        status(unsafe { ito_lt_torrent_open_loopback(queue, port.get().into(), &mut handle) })?;
        NonZeroU64::new(handle)
            .map(Self)
            .ok_or(NativeError::Protocol)
    }

    pub(crate) fn load_magnet(&mut self, magnet: &[u8]) -> Result<(), NativeError> {
        let n = limit(magnet.len(), 4096)?;
        if !core::str::from_utf8(magnet).is_ok_and(crate::validate_topics) {
            return Err(NativeError::Invalid);
        }
        // SAFETY: Pass exactly the initialized bytes, with no implicit terminator.
        status(unsafe { ito_lt_torrent_load_magnet(self.0.get(), magnet.as_ptr(), n) })
    }

    pub(crate) fn start(&mut self) -> Result<(), NativeError> {
        // SAFETY: Pass only a generation-checked handle by value.
        status(unsafe { ito_lt_torrent_start(self.0.get()) })
    }

    pub(crate) fn paused(&mut self) -> Result<bool, NativeError> {
        let mut value = u32::MAX;
        // SAFETY: An aligned exclusive output remains valid throughout the call.
        status(unsafe { ito_lt_torrent_paused(self.0.get(), &mut value) })?;
        flag(value)
    }

    pub(crate) fn reset(&mut self) -> Result<(), NativeError> {
        // SAFETY: Pass only a generation-checked handle by value.
        status(unsafe { ito_lt_torrent_reset(self.0.get()) })
    }

    pub(crate) fn recheck(&mut self, index: u32, data: &[u8]) -> Result<(), NativeError> {
        let n = limit(data.len(), MAX_PIECE)?;
        // SAFETY: Native code copies exactly n readable bytes before returning.
        status(unsafe { ito_lt_torrent_recheck(self.0.get(), index, data.as_ptr(), n) })
    }
}
