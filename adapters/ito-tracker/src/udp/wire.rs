//! Big-endian BEP 15 packets plus bounded BEP 41 URLData options for
//! non-default routes. Never silently truncate or omit a credential.

use super::{Announce, Result, TrackerError, TrackerReply};
use crate::peers::Peers;
use ito_ports::network::TrackerEvent;

// A tracker can ignore numwant. Inspect a complete IPv4 datagram before
// truncating the candidate list. Exclude the minimum IP and UDP headers.
pub(super) const MAX_REPLY: usize = 65_535 - 20 - 8;
const MAX_PACKET: usize = 1200;

pub(super) fn connect(transaction: u32) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&0x0000_0417_2710_1980_u64.to_be_bytes());
    bytes[12..].copy_from_slice(&transaction.to_be_bytes());
    bytes
}

pub(super) fn announce(request: &Announce, target: &str, transaction: u32) -> Result<Vec<u8>> {
    let mut packet = Vec::with_capacity(MAX_PACKET);
    // Replaced with the returned connection ID immediately before sending.
    packet.extend_from_slice(&[0; 8]);
    packet.extend_from_slice(&1_u32.to_be_bytes());
    packet.extend_from_slice(&transaction.to_be_bytes());
    packet.extend_from_slice(&request.info_hash);
    packet.extend_from_slice(&request.peer_id);
    for counter in [request.downloaded, request.left, request.uploaded] {
        packet.extend_from_slice(&counter.to_be_bytes());
    }
    let event: u32 = match request.event {
        TrackerEvent::Update => 0,
        TrackerEvent::Completed => 1,
        TrackerEvent::Started => 2,
        TrackerEvent::Stopped => 3,
    };
    packet.extend_from_slice(&event.to_be_bytes());
    packet.extend_from_slice(&[0; 4]); // No alternate IP.
    packet.extend_from_slice(&request.key.to_be_bytes());
    packet.extend_from_slice(&u32::from(request.num_want).to_be_bytes());
    packet.extend_from_slice(&request.port.map_or(0, u16::from).to_be_bytes());
    if !matches!(target, "" | "/announce") {
        for chunk in target.as_bytes().chunks(255) {
            if packet.len() > MAX_PACKET - 2 - chunk.len() {
                return Err(TrackerError::Limit);
            }
            packet.extend_from_slice(&[2, chunk.len() as u8]);
            packet.extend_from_slice(chunk);
        }
    }
    Ok(packet)
}

pub(super) fn matches(packet: &[u8], reply: &[u8]) -> Result<bool> {
    if reply.len() < 8 {
        return Err(TrackerError::Malformed);
    }
    if reply[4..8] != packet[12..16] {
        return Ok(false);
    }
    if reply.len() > MAX_REPLY {
        return Err(TrackerError::Limit);
    }
    if reply[..4] == 3_u32.to_be_bytes() {
        return Err(TrackerError::Rejected);
    }
    if reply[..4] != packet[8..12] {
        return Err(TrackerError::Malformed);
    }
    Ok(true)
}

pub(super) fn reply(payload: &[u8], want: u16) -> Result<TrackerReply> {
    let (header, data) = payload
        .split_first_chunk::<12>()
        .ok_or(TrackerError::Malformed)?;
    let interval = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    let mut peers = Peers::new(want, crate::PeerFamilies::Ipv4);
    peers.compact_v4(data)?;
    peers.finish(interval, 0)
}
