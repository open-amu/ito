//! Only one IPv4 CONNECT to the prevalidated numeric tracker is permitted.
//! The local first hop never selects a resolver or receives credentials in
//! a negotiation. Both handshake rounds use the original request deadline.

#[cfg(test)]
mod tests;

use super::{Result, TrackerError, failure};
use ito_domain::SourcePrivacy;
use ito_ports::network::ProxyEndpoint;
use std::{
    io::{Read, Write},
    net::{SocketAddr, SocketAddrV4},
};

pub(super) fn connect(
    wire: &mut (impl Read + Write),
    actual: SocketAddr,
    expected: ProxyEndpoint,
    target: SocketAddrV4,
    privacy: SourcePrivacy,
) -> Result<()> {
    let local = |error| crate::route_error(privacy, error);
    let header = negotiate(wire, actual, expected, target).map_err(local)?;
    match header {
        [5, 0, 0, 1] => {}
        // A private site can be replaced only on a complete, valid report
        // of host unreachable or connection refused. Network failure stays local.
        [5, 4 | 5, 0, 1] if privacy == SourcePrivacy::Private => {}
        [5, 2, 0, _] => return Err(local(TrackerError::Forbidden)),
        [5, 1 | 3..=8, 0, _] => return Err(local(TrackerError::Unavailable)),
        _ => return Err(local(TrackerError::Malformed)),
    }
    // BND.ADDR and BND.PORT describe the proxy's socket. They never count
    // as tracker or peer evidence, and cannot redirect the next request.
    wire.read_exact(&mut [0; 6])
        .map_err(failure)
        .map_err(local)?;
    if header[1] != 0 {
        return Err(TrackerError::Unavailable);
    }
    Ok(())
}

fn negotiate(
    wire: &mut (impl Read + Write),
    actual: SocketAddr,
    expected: ProxyEndpoint,
    target: SocketAddrV4,
) -> Result<[u8; 4]> {
    if actual != SocketAddr::V4(expected.address()) {
        return Err(TrackerError::Forbidden);
    }
    // RFC 1928. The only offered method is no authentication.
    wire.write_all(&[5, 1, 0]).map_err(failure)?;
    let mut method = [0; 2];
    wire.read_exact(&mut method).map_err(failure)?;
    match method {
        [5, 0] => {}
        [5, _] => return Err(TrackerError::Forbidden),
        _ => return Err(TrackerError::Malformed),
    }

    let mut command = [5, 1, 0, 1, 0, 0, 0, 0, 0, 0];
    command[4..8].copy_from_slice(&target.ip().octets());
    command[8..].copy_from_slice(&target.port().to_be_bytes());
    wire.write_all(&command).map_err(failure)?;
    let mut header = [0; 4];
    wire.read_exact(&mut header).map_err(failure)?;
    Ok(header)
}
