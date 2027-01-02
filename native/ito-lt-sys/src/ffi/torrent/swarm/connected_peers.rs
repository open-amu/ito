//! Decode the whole fixed page before delivery. An untrusted client name
//! may be absent, but malformed lengths and counters invalidate every row.

use super::{NativeError, Torrent, status};
use crate::{ConnectedPeer, Transport, ffi::endpoint::Endpoint};

#[cfg(test)]
mod tests;

const LIMIT: usize = Transport::MAX_SESSION_CONNECTIONS as usize;

#[repr(C)]
#[derive(Clone, Copy)]
struct Peer {
    address: Endpoint,
    progress_ppm: u32,
    download_bytes_per_second: u32,
    upload_bytes_per_second: u32,
    client_size: u32,
    client: [u8; 64],
}

#[repr(C)]
struct Page {
    count: u32,
    rows: [Peer; LIMIT],
}

const _: () = {
    assert!(size_of::<Peer>() == 104);
    assert!(core::mem::offset_of!(Peer, progress_ppm) == 24);
    assert!(core::mem::offset_of!(Peer, client) == 40);
    assert!(size_of::<Page>() == 4 + 104 * LIMIT);
};

// SAFETY: The fixed records match ito_lt.h. The output lives through
// the synchronous call and the bridge retains no borrow.
unsafe extern "C" {
    fn ito_lt_torrent_connected_peers(session: u64, page: *mut Page) -> u32;
}

impl Page {
    fn decode(&self) -> Result<Vec<ConnectedPeer>, NativeError> {
        self.rows
            .get(..self.count as usize)
            .ok_or(NativeError::Protocol)?
            .iter()
            .map(Peer::decode)
            .collect()
    }
}

impl Peer {
    fn decode(&self) -> Result<ConnectedPeer, NativeError> {
        let address = self.address.decode()?;
        if address.port() == 0
            || address.ip().is_unspecified()
            || address.ip().is_multicast()
            || self.progress_ppm > 1_000_000
            || self.download_bytes_per_second > i32::MAX as u32
            || self.upload_bytes_per_second > i32::MAX as u32
        {
            return Err(NativeError::Protocol);
        }
        let bytes = self
            .client
            .get(..self.client_size as usize)
            .ok_or(NativeError::Protocol)?;
        let client = str::from_utf8(bytes)
            .ok()
            .filter(|s| {
                s.chars()
                    .all(|c| c.is_alphanumeric() || " -_./+()[]".contains(c))
            })
            .unwrap_or_default();
        Ok(ConnectedPeer {
            address,
            client: client.into(),
            progress_ppm: self.progress_ppm,
            download_bytes_per_second: self.download_bytes_per_second,
            upload_bytes_per_second: self.upload_bytes_per_second,
        })
    }
}

impl Torrent {
    pub(crate) fn connected_peers(&mut self) -> Result<Vec<ConnectedPeer>, NativeError> {
        let mut page = Page {
            count: u32::MAX,
            rows: [Peer {
                address: Endpoint::default(),
                progress_ppm: 0,
                download_bytes_per_second: 0,
                upload_bytes_per_second: 0,
                client_size: 0,
                client: [0; 64],
            }; LIMIT],
        };
        // SAFETY: The exclusive page is initialized, correctly sized,
        // aligned and valid for the entire synchronous operation.
        status(unsafe { ito_lt_torrent_connected_peers(self.0.get(), &mut page) })?;
        page.decode()
    }
}
