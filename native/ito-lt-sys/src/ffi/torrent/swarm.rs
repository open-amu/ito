//! The C boundary copies a bounded list of ports during registration and
//! fills one fixed-width observation per readback. No borrowed storage escapes.

mod connected_peers;

use super::{MAX_QUEUE, NativeError, NonZeroU64, Torrent, check_abi, flag, limit, status};
use crate::SwarmStatus;
use core::num::NonZeroU16;

const MAX_SEEDS: usize = 8;

#[repr(C)]
#[derive(Default)]
struct Swarm {
    uploaded_bytes: u64,
    upload_rejected: u64,
    listen_port: u32,
    encrypted_peers: u32,
    incoming_peers: u32,
    upload_enabled: u32,
    eligible: u32,
    upload_pending: u32,
    upload_fault: u32,
    download_limit: u32,
    upload_limit: u32,
    plaintext_peers: u32,
    accepted_bytes: u64,
    pex_peers: u32,
}

// SAFETY: Signatures and layout match ito_lt.h. No exceptions cross the ABI.
unsafe extern "C" {
    fn ito_lt_torrent_open_swarm(
        queue: u32,
        ports: *const u16,
        count: u32,
        download_limit: u32,
        upload_limit: u32,
        plaintext: u32,
        session: *mut u64,
    ) -> u32;
    fn ito_lt_torrent_swarm(session: u64, observation: *mut Swarm) -> u32;
    fn ito_lt_torrent_set_upload(session: u64, enabled: u32) -> u32;
}

impl Torrent {
    pub(crate) fn open_swarm(
        queue: usize,
        ports: &[NonZeroU16],
        download_limit: u32,
        upload_limit: u32,
        plaintext: bool,
    ) -> Result<Self, NativeError> {
        check_abi()?;
        let queue = limit(queue, MAX_QUEUE)?;
        let count = limit(ports.len(), MAX_SEEDS)?;
        let mut raw = [0u16; MAX_SEEDS];
        for (slot, port) in raw.iter_mut().zip(ports) {
            *slot = port.get();
        }
        let mut handle = 0;
        // SAFETY: The first count entries and the disjoint output slot are
        // initialized, aligned and valid for the full call.
        status(unsafe {
            ito_lt_torrent_open_swarm(
                queue,
                raw.as_ptr(),
                count,
                download_limit,
                upload_limit,
                u32::from(plaintext),
                &mut handle,
            )
        })?;
        NonZeroU64::new(handle)
            .map(Self)
            .ok_or(NativeError::Protocol)
    }

    pub(crate) fn set_upload(&mut self, enabled: bool) -> Result<(), NativeError> {
        // SAFETY: Both values are passed by value and checked by the bridge.
        status(unsafe { ito_lt_torrent_set_upload(self.0.get(), u32::from(enabled)) })
    }

    pub(crate) fn swarm(&mut self) -> Result<SwarmStatus, NativeError> {
        let mut raw = Swarm::default();
        // SAFETY: This exclusive output is initialized, aligned and never retained.
        status(unsafe { ito_lt_torrent_swarm(self.0.get(), &mut raw) })?;
        decode(raw)
    }
}

fn decode(raw: Swarm) -> Result<SwarmStatus, NativeError> {
    let connected = raw
        .encrypted_peers
        .checked_add(raw.plaintext_peers)
        .ok_or(NativeError::Protocol)?;
    if raw.incoming_peers > connected
        || raw.pex_peers > connected - raw.incoming_peers
        || (raw.encrypted_peers > 0 && raw.plaintext_peers > 0)
        || raw.upload_pending > 32
        || !(1..=crate::Transport::MAX_RATE).contains(&raw.download_limit)
        || !(1..=crate::Transport::MAX_RATE).contains(&raw.upload_limit)
        || raw.eligible > raw.upload_enabled
        || (raw.upload_enabled != 0 && raw.upload_fault != 0)
    {
        return Err(NativeError::Protocol);
    }
    Ok(SwarmStatus {
        listen_port: u16::try_from(raw.listen_port).map_err(|_| NativeError::Protocol)?,
        encrypted_peers: raw.encrypted_peers,
        incoming_peers: raw.incoming_peers,
        pex_peers: raw.pex_peers,
        plaintext_peers: raw.plaintext_peers,
        accepted_bytes: raw.accepted_bytes,
        upload_enabled: flag(raw.upload_enabled)?,
        eligible: flag(raw.eligible)?,
        uploaded_bytes: raw.uploaded_bytes,
        upload_pending: raw.upload_pending,
        upload_rejected: raw.upload_rejected,
        upload_fault: flag(raw.upload_fault)?,
        download_limit: raw.download_limit,
        upload_limit: raw.upload_limit,
    })
}

#[cfg(test)]
mod tests;
