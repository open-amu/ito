//! Transport settings cross the ABI as three bounded integers. Only the
//! all-zero tuple is a closed receipt, never a request for unlimited rates.

use super::{NativeError, Torrent, status};
use crate::Transport;

// Neither a zero field nor an unwritten u32::MAX can lift a ceiling.
const UNLIMITED: u32 = 0x8000_0000;

pub(super) fn encode(transport: Transport) -> (u32, u32, u32) {
    match transport.limits() {
        Some((count, down, up)) => (count, down.unwrap_or(UNLIMITED), up.unwrap_or(UNLIMITED)),
        None => (0, 0, 0),
    }
}

pub(super) fn decode_rate(raw: u32) -> Result<Option<u32>, NativeError> {
    match raw {
        UNLIMITED => Ok(None),
        1..=Transport::MAX_RATE => Ok(Some(raw)),
        _ => Err(NativeError::Protocol),
    }
}

#[repr(C)]
#[derive(Default)]
pub(super) struct Actual {
    connections: u32,
    download: u32,
    upload: u32,
}

impl Actual {
    pub(super) fn decode(&self) -> Result<Transport, NativeError> {
        if (self.connections, self.download, self.upload) == (0, 0, 0) {
            return Ok(Transport::CLOSED);
        }
        Transport::outbound_tcp(
            self.connections,
            decode_rate(self.download)?,
            decode_rate(self.upload)?,
        )
        .ok_or(NativeError::Protocol)
    }
}

// SAFETY: Fixed-width signatures and output layout match ito_lt.h.
// The bridge never retains the output slot or propagates exceptions.
unsafe extern "C" {
    fn ito_lt_torrent_configure_transport(
        session: u64,
        connections: u32,
        download: u32,
        upload: u32,
    ) -> u32;
    fn ito_lt_torrent_inspect_transport(session: u64, actual: *mut Actual) -> u32;
}

impl Torrent {
    pub(crate) fn configure_transport(&mut self, transport: Transport) -> Result<(), NativeError> {
        let (connections, download, upload) = encode(transport);
        // SAFETY: All inputs are passed by value and checked again by the bridge.
        status(unsafe {
            ito_lt_torrent_configure_transport(self.0.get(), connections, download, upload)
        })
    }

    pub(crate) fn inspect_transport(&mut self) -> Result<Transport, NativeError> {
        // An unwritten output must fail decoding even if the bridge reports success.
        let mut actual = Actual {
            connections: u32::MAX,
            download: u32::MAX,
            upload: u32::MAX,
        };
        // SAFETY: The uniquely borrowed slot is initialized and lives across the call.
        status(unsafe { ito_lt_torrent_inspect_transport(self.0.get(), &mut actual) })?;
        actual.decode()
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
impl Actual {
    pub(super) fn open_for_test(connections: u32) -> Self {
        Self {
            connections,
            download: 10000,
            upload: 5000,
        }
    }
}
