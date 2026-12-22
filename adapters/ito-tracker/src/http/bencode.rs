//! Consume a bounded reply including unknown extensions. Trackers may
//! vary dictionary order. Duplicate keys never override a previous field.

mod cursor;

use super::{MAX_BODY, Result, TrackerError, TrackerReply};
use crate::peers::Peers;
use cursor::Cursor;

pub(super) fn parse(data: &[u8], want: u16) -> Result<TrackerReply> {
    if data.len() > MAX_BODY {
        return Err(TrackerError::Limit);
    }
    let mut reply = Cursor::new(data);
    let mut interval = None;
    let mut minimum = 0;
    let mut peers = None;
    reply.dictionary(1, |key, value| {
        match key {
            b"failure reason" => return Err(TrackerError::Rejected),
            b"interval" => interval = Some(seconds(value)?),
            b"min interval" => minimum = seconds(value)?,
            b"peers" => {
                let mut found = Peers::new(want);
                if value.is_list() {
                    value.list(2, |entry| peer(entry, &mut found))?;
                } else {
                    found.compact(value.bytes()?)?;
                }
                peers = Some(found);
            }
            _ => value.skip(2)?,
        }
        Ok(())
    })?;
    if !reply.done() {
        return Err(TrackerError::Malformed);
    }
    let interval = interval
        .filter(|value| *value > 0)
        .ok_or(TrackerError::Malformed)?;
    peers
        .ok_or(TrackerError::Malformed)?
        .finish(interval.max(minimum))
}

fn seconds(value: &mut Cursor<'_>) -> Result<u32> {
    let n = value.integer()?;
    if n < 0 {
        return Err(TrackerError::Malformed);
    }
    u32::try_from(n).map_err(|_| TrackerError::Limit)
}

fn peer(entry: &mut Cursor<'_>, peers: &mut Peers) -> Result<()> {
    let mut ip = None;
    let mut port = None;
    entry.dictionary(3, |key, value| {
        match key {
            b"ip" => ip = Some(value.bytes()?),
            b"port" => port = Some(value.integer()?),
            _ => value.skip(4)?,
        }
        Ok(())
    })?;
    let address = ip.ok_or(TrackerError::Malformed)?;
    let address = str::from_utf8(address)
        .ok()
        .and_then(|text| text.parse().ok());
    let port =
        u16::try_from(port.ok_or(TrackerError::Malformed)?).map_err(|_| TrackerError::Malformed)?;
    peers.offer(address, port)
}
