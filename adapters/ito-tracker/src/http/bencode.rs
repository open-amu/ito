//! Consume a bounded reply including unknown extensions. Trackers may
//! vary dictionary order. Duplicate keys never override a previous field.

mod cursor;
#[cfg(test)]
mod tests;

use super::{MAX_BODY, Result, TrackerError, TrackerReply};
use crate::{PeerFamilies, peers::Peers};
use cursor::Cursor;

pub(super) fn parse(data: &[u8], want: u16, families: PeerFamilies) -> Result<TrackerReply> {
    if data.len() > MAX_BODY {
        return Err(TrackerError::Limit);
    }
    let mut reply = Cursor::new(data);
    let mut interval = None;
    let mut minimum = 0;
    let mut peers = Peers::new(want, families);
    let mut has_list = false;
    reply.dictionary(1, |key, value| {
        match key {
            b"failure reason" => return Err(TrackerError::Rejected),
            b"interval" => interval = Some(seconds(value)?),
            b"min interval" => minimum = seconds(value)?,
            b"peers" => {
                has_list = true;
                if value.is_list() {
                    value.list(2, |entry| peer(entry, &mut peers))?;
                } else {
                    peers.compact_v4(value.bytes()?)?;
                }
            }
            b"peers6" => {
                has_list = true;
                peers.compact_v6(value.bytes()?)?;
            }
            _ => value.skip(2)?,
        }
        Ok(())
    })?;
    if !reply.done() || !has_list {
        return Err(TrackerError::Malformed);
    }
    let interval = interval
        .filter(|value| *value > 0)
        .ok_or(TrackerError::Malformed)?;
    peers.finish(interval.max(minimum))
}

fn seconds(value: &mut Cursor<'_>) -> Result<u32> {
    let digits = value.unsigned_digits()?.ok_or(TrackerError::Malformed)?;
    // Even an interval wider than the port must reach the scheduler's
    // longest normal delay instead of the much shorter failure backoff.
    Ok(digits.parse().unwrap_or(u32::MAX))
}

fn peer(entry: &mut Cursor<'_>, peers: &mut Peers) -> Result<()> {
    let mut ip = None;
    let mut port = None;
    entry.dictionary(3, |key, value| {
        match key {
            b"ip" if value.is_bytes() => {
                ip = str::from_utf8(value.bytes()?)
                    .ok()
                    .and_then(|text| text.parse().ok());
            }
            b"port" if value.is_integer() => {
                port = value
                    .unsigned_digits()?
                    .and_then(|digits| digits.parse().ok());
            }
            _ => value.skip(4)?,
        }
        Ok(())
    })?;
    if let (Some(ip), Some(port)) = (ip, port) {
        peers.offer(ip, port);
    }
    Ok(())
}
