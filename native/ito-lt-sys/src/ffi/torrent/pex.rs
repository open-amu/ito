//! Copy and independently verify a bounded page before exposing any
//! suggestions. A malformed native response invalidates the entire page.

use super::{NativeError, Torrent, status};
use core::net::{Ipv4Addr, SocketAddrV4};

const LIMIT: usize = 128;

#[repr(C)]
struct Page {
    count: u32,
    peers: [[u32; 2]; LIMIT],
}

const _: () = assert!(size_of::<Page>() == 1028);

// SAFETY: The declaration matches ito_pex.h. All endpoints are pairs of
// host-order 32-bit integers. Neither the page nor a callback is retained.
unsafe extern "C" {
    fn ito_lt_torrent_poll_pex(session: u64, page: *mut Page) -> u32;
}

impl Page {
    fn decode(self) -> Result<Vec<SocketAddrV4>, NativeError> {
        let rows = self
            .peers
            .get(..self.count as usize)
            .ok_or(NativeError::Protocol)?;
        let mut result = Vec::with_capacity(rows.len());
        for &[address, port] in rows {
            let port = u16::try_from(port).map_err(|_| NativeError::Protocol)?;
            let peer = SocketAddrV4::new(Ipv4Addr::from_bits(address), port);
            if !Torrent::tracker_peer_allowed(peer) || result.contains(&peer) {
                return Err(NativeError::Protocol);
            }
            result.push(peer);
        }
        Ok(result)
    }
}

impl Torrent {
    pub(crate) fn poll_pex(&mut self) -> Result<Vec<SocketAddrV4>, NativeError> {
        let mut page = Page {
            count: u32::MAX,
            peers: [[0; 2]; LIMIT],
        };
        // SAFETY: Only the owned token and a uniquely borrowed, aligned
        // output of the ABI's exact size cross this synchronous boundary.
        status(unsafe { ito_lt_torrent_poll_pex(self.0.get(), &mut page) })?;
        page.decode()
    }
}

#[cfg(test)]
mod tests;
