//! A preference changes only the missing pieces of an existing selection.

use super::{NativeError, TorrentSession};

impl TorrentSession {
    /// Prefer selected files without changing the selection or existing
    /// playback deadlines. Supply one 0 or 1 per native slot, with 0 for
    /// padding and unselected files. A new selection clears the preference.
    pub fn prefer_files(&mut self, preferred: &[u8]) -> Result<(), NativeError> {
        self.handle()?.prefer_files(preferred)
    }

    /// Check this exact preference and the live picker without applying it.
    /// Use after a lost reply. A different observation never permits a retry.
    pub fn inspect_preferences(&mut self, preferred: &[u8]) -> Result<bool, NativeError> {
        self.handle()?.inspect_preferences(preferred)
    }
}
