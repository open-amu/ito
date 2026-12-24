//! A waiter holds only a copy of the session handle. The bridge never
//! serializes its wait behind the session's calls, and the generation check
//! keeps the copy from ever reaching a later session.

use super::{NativeError, NonZeroU64, Torrent, status};

// SAFETY: Matches ito_lt.h. The bridge retains no Rust memory, catches
// exceptions and writes one integer before returning.
unsafe extern "C" {
    fn ito_lt_torrent_wait_disk(session: u64, after: u64, timeout_us: u32, ticket: *mut u64)
    -> u32;
}

/// A copy of one session's handle for a thread other than its owner.
#[derive(Debug)]
pub(crate) struct DiskWait(NonZeroU64);

impl DiskWait {
    /// The ticket of an undelivered request newer than `after`, or zero once
    /// `timeout_us` elapses. Stale once the session closes.
    pub(crate) fn wait(&self, after: u64, timeout_us: u32) -> Result<u64, NativeError> {
        let mut ticket = 0;
        // SAFETY: Unique aligned integer, written at most once before return.
        status(unsafe { ito_lt_torrent_wait_disk(self.0.get(), after, timeout_us, &mut ticket) })?;
        Ok(ticket)
    }
}

impl Torrent {
    pub(crate) fn disk_wait(&self) -> DiskWait {
        DiskWait(self.0)
    }
}
