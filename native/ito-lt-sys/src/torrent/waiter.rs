//! A waiter only learns that a disk request is waiting. Servicing it stays
//! with the session's single owner, so waiting never contends with its calls.

use super::TorrentSession;
use crate::{NativeError, ffi::torrent::DiskWait};
use std::time::Duration;

impl TorrentSession {
    /// A waiter for another thread, which learns when [Self::service] has
    /// work without waiting for, or blocking, this session's calls.
    pub fn disk_waiter(&self) -> Result<DiskWaiter, NativeError> {
        let handle = self.live.as_ref().ok_or(NativeError::Stale)?;
        Ok(DiskWaiter {
            native: handle.disk_wait(),
            reported: 0,
        })
    }
}

/// Blocks a thread other than the session's owner until a disk request
/// waits for [crate::TorrentSession::service]. It holds no native resource:
/// closing the session releases a blocked wait with [NativeError::Stale], and
/// every later wait is stale too, even after the slot is reused.
#[derive(Debug)]
pub struct DiskWaiter {
    native: DiskWait,
    reported: u64,
}

impl DiskWaiter {
    /// Wait at most `timeout`, saturated at about 71 minutes, for an
    /// undelivered request newer than the last one this waiter reported.
    /// True if one is waiting, false on timeout. A request already waiting
    /// when the waiter was created is reported by the first call, so no
    /// request is missed between creating the waiter and waiting.
    pub fn wait(&mut self, timeout: Duration) -> Result<bool, NativeError> {
        let micros = u32::try_from(timeout.as_micros()).unwrap_or(u32::MAX);
        let ticket = self.native.wait(self.reported, micros)?;
        if ticket == 0 {
            return Ok(false);
        }
        // Tickets only grow, and the bridge reports only newer ones.
        if ticket <= self.reported {
            return Err(NativeError::Protocol);
        }
        self.reported = ticket;
        Ok(true)
    }
}
