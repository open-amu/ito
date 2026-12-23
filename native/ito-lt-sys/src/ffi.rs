//! Only this module can name a raw handle. Native output storage is borrowed
//! for one call, with capacities derived from actual initialized slices.

#![allow(unsafe_code)]

pub(super) mod discovery;
mod endpoint;
pub(super) mod torrent;

use core::num::NonZeroU64;

use super::{NativeError, check_abi};

pub(super) const MAX_PAGE: usize = 64;
const MAX_QUEUE: usize = 1024;

// Only integers cross the ABI. All bit patterns are valid until decoding.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Alert {
    pub(super) sequence: u64,
    pub(super) payload_bytes: u64,
    pub(super) kind: u32,
    pub(super) reserved: u32,
}

#[repr(C)]
pub(super) struct Batch {
    pub(super) loss_epoch: u64,
    pub(super) count: u32,
    pub(super) more: u32,
}

// SAFETY: The declarations and integer layouts mirror include/ito_lt.h.
// The bridge catches exceptions, retains no addresses and makes no callbacks.
unsafe extern "C" {
    fn ito_lt_abi_version() -> u32;
    fn ito_lt_library_version() -> u32;
    fn ito_lt_session_open(queue_limit: u32, session: *mut u64) -> u32;
    fn ito_lt_session_close(session: u64) -> u32;
    fn ito_lt_session_post_stats(session: u64) -> u32;
    fn ito_lt_session_poll(
        session: u64,
        alerts: *mut Alert,
        capacity: u32,
        batch: *mut Batch,
    ) -> u32;
}

pub(super) fn abi_version() -> u32 {
    // SAFETY: This no-argument version query is the first call on any bridge.
    unsafe { ito_lt_abi_version() }
}

pub(super) fn library_version() -> u32 {
    // SAFETY: The ABI was checked before this query. C++ owns and checks
    // the version string and returns zero on failure.
    unsafe { ito_lt_library_version() }
}

pub(super) struct Handle(NonZeroU64);

impl Handle {
    pub(super) fn open(queue_limit: usize) -> Result<Self, NativeError> {
        check_abi()?;
        let queue_limit = limit(queue_limit, MAX_QUEUE)?;
        let mut session = 0;
        // SAFETY: The version is pinned. The only output is a unique, aligned
        // local integer. The native registry owns all session memory.
        status(unsafe { ito_lt_session_open(queue_limit, &mut session) })?;
        NonZeroU64::new(session)
            .map(Self)
            .ok_or(NativeError::Protocol)
    }

    pub(super) fn close(&mut self) -> Result<(), NativeError> {
        // SAFETY: The registry checks the slot and generation before revoking
        // access. Even a stale handle cannot refer to freed memory.
        status(unsafe { ito_lt_session_close(self.0.get()) })
    }

    pub(super) fn post_stats(&mut self) -> Result<(), NativeError> {
        // SAFETY: A checked session token is passed by value. The asynchronous
        // request stores no pointer to its Rust caller.
        status(unsafe { ito_lt_session_post_stats(self.0.get()) })
    }

    pub(super) fn poll(&mut self, alerts: &mut [Alert]) -> Result<Batch, NativeError> {
        let capacity = limit(alerts.len(), MAX_PAGE)?;
        let mut batch = Batch {
            loss_epoch: 0,
            count: u32::MAX,
            more: u32::MAX,
        };
        // SAFETY: The slice is writable for exactly capacity items and disjoint
        // from batch. Both are initialized and live for the entire synchronous copy.
        status(unsafe {
            ito_lt_session_poll(self.0.get(), alerts.as_mut_ptr(), capacity, &mut batch)
        })?;
        Ok(batch)
    }
}

fn limit(value: usize, maximum: usize) -> Result<u32, NativeError> {
    if !(1..=maximum).contains(&value) {
        return Err(NativeError::Invalid);
    }
    u32::try_from(value).map_err(|_| NativeError::Invalid)
}

fn status(code: u32) -> Result<(), NativeError> {
    match code {
        0 => Ok(()),
        1 => Err(NativeError::Invalid),
        2 => Err(NativeError::Stale),
        3 => Err(NativeError::Busy),
        4 => Err(NativeError::Failed),
        _ => Err(NativeError::Protocol),
    }
}

#[cfg(test)]
mod tests;
