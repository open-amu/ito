//! Copy and independently verify a bounded page before exposing any
//! suggestions. A malformed native response invalidates the entire page.

use super::{NativeError, Torrent, status};
use crate::ffi::endpoint::Endpoint;
use core::net::SocketAddr;

const LIMIT: usize = 128;

#[repr(C)]
struct Page {
    count: u32,
    peers: [Endpoint; LIMIT],
}

const _: () = assert!(size_of::<Page>() == 3076);

// SAFETY: The declaration matches ito_pex.h. Endpoints use the same layout
// as the discovery and transfer APIs. Neither the page nor a callback is retained.
unsafe extern "C" {
    fn ito_lt_torrent_poll_pex(session: u64, page: *mut Page) -> u32;
}

impl Page {
    fn decode(self) -> Result<Vec<SocketAddr>, NativeError> {
        let rows = self
            .peers
            .get(..self.count as usize)
            .ok_or(NativeError::Protocol)?;
        let mut result = Vec::with_capacity(rows.len());
        for row in rows {
            let peer = row.decode()?;
            if !Torrent::tracker_peer_allowed(peer) || result.contains(&peer) {
                return Err(NativeError::Protocol);
            }
            result.push(peer);
        }
        Ok(result)
    }
}

impl Torrent {
    pub(crate) fn poll_pex(&mut self) -> Result<Vec<SocketAddr>, NativeError> {
        let mut page = Page {
            count: u32::MAX,
            peers: [Endpoint::default(); LIMIT],
        };
        // SAFETY: Only the owned token and a uniquely borrowed, aligned
        // output of the ABI's exact size cross this synchronous boundary.
        status(unsafe { ito_lt_torrent_poll_pex(self.0.get(), &mut page) })?;
        page.decode()
    }
}

#[cfg(test)]
mod tests;
