//! Preferences borrow a complete, bounded slot mask. Never retain a
//! pointer across calls, including a readback after a lost result.

use super::{MAX_TOKENS, NativeError, Torrent, flag, limit, status};

// SAFETY: Both declarations match ito_lt.h. Calls use the validated
// session generation and return before any input lifetime ends.
unsafe extern "C" {
    fn ito_lt_torrent_prefer_files(session: u64, flags: *const u8, count: u32) -> u32;
    fn ito_lt_torrent_inspect_preferences(
        session: u64,
        flags: *const u8,
        count: u32,
        matches: *mut u32,
    ) -> u32;
}

impl Torrent {
    pub(crate) fn prefer_files(&mut self, preferred: &[u8]) -> Result<(), NativeError> {
        let n = limit(preferred.len(), MAX_TOKENS)?;
        // SAFETY: Exactly n readable bytes, borrowed until the owner returns.
        status(unsafe { ito_lt_torrent_prefer_files(self.0.get(), preferred.as_ptr(), n) })
    }

    pub(crate) fn inspect_preferences(&mut self, preferred: &[u8]) -> Result<bool, NativeError> {
        let n = limit(preferred.len(), MAX_TOKENS)?;
        let mut matched = 0;
        // SAFETY: The scalar output is disjoint from n borrowed input bytes.
        status(unsafe {
            ito_lt_torrent_inspect_preferences(self.0.get(), preferred.as_ptr(), n, &mut matched)
        })?;
        flag(matched)
    }
}
