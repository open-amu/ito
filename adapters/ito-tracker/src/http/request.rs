//! Encode binary IDs byte for byte. The tracker URL has already been
//! authenticated. Preserve its path, escaping and query string verbatim.

use super::{Announce, Endpoint, Result, TrackerError};
use ito_ports::network::TrackerEvent;
use std::fmt::Write;

pub(super) fn encode(origin: &Endpoint<'_>, request: &Announce) -> Result<String> {
    let mut wire = String::from("GET ");
    if !origin.target.starts_with('/') {
        wire.push('/');
    }
    wire.push_str(origin.target);
    if let Some((_, query)) = origin.target.split_once('?') {
        if !query.is_empty() && !query.ends_with('&') {
            wire.push('&');
        }
    } else {
        wire.push('?');
    }
    for (name, digest) in [
        ("info_hash=", request.info_hash),
        ("&peer_id=", request.peer_id),
    ] {
        wire.push_str(name);
        for byte in digest {
            write!(wire, "%{byte:02X}").map_err(|_| TrackerError::Limit)?;
        }
    }
    let event = match request.event {
        TrackerEvent::Started => "&event=started",
        TrackerEvent::Update => "",
        TrackerEvent::Completed => "&event=completed",
        TrackerEvent::Stopped => "&event=stopped",
    };
    write!(
        wire,
        "&port={}&uploaded={}&downloaded={}&left={}&key={:08X}&numwant={}&compact=1&no_peer_id=1{event} HTTP/1.1\r\n\
         Host: {}\r\nUser-Agent: Ito/{}\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
        request.port.map_or(0, u16::from), request.uploaded, request.downloaded,
        request.left, request.key, request.num_want,
        origin.authority, env!("CARGO_PKG_VERSION")
    ).map_err(|_| TrackerError::Limit)?;
    Ok(wire)
}
