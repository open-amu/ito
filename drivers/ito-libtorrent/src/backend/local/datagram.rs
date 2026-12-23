//! Parse only one complete BEP 14 datagram. The source IP always comes
//! from recv_from. Headers can name a port, never a replacement address.

use std::fmt::Write;

pub(super) const MAX_BYTES: usize = 1400;
const REQUEST: &str = "BT-SEARCH * HTTP/1.1";
const HOST: &str = "239.192.152.143:6771";

pub(super) fn announcement(topic: &[u8; 20], listener: u16) -> String {
    let mut message = format!("{REQUEST}\r\nHost: {HOST}\r\nPort: {listener}\r\nInfohash: ");
    for byte in topic {
        write!(&mut message, "{byte:02X}").expect("writing to String");
    }
    message.push_str("\r\n\r\n\r\n");
    message
}

fn matches(value: &str, topic: &[u8; 20]) -> Option<bool> {
    if value.len() != 40 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut equal = true;
    for (expected, hex) in topic.iter().zip(value.as_bytes().as_chunks::<2>().0) {
        let byte = u8::from_str_radix(str::from_utf8(hex).ok()?, 16).ok()?;
        equal &= *expected == byte;
    }
    Some(equal)
}

pub(super) fn port(packet: &[u8], topic: &[u8; 20]) -> Option<u16> {
    if packet.len() > MAX_BYTES || !packet.is_ascii() {
        return None;
    }
    let text = str::from_utf8(packet).ok()?;
    let headers = text
        .strip_suffix("\r\n\r\n\r\n")
        .or_else(|| text.strip_suffix("\r\n\r\n"))?;
    let mut lines = headers.split("\r\n");
    if lines.next()? != REQUEST {
        return None;
    }
    let mut host = false;
    let mut listener = None;
    let mut authorized = false;
    for line in lines {
        if line.bytes().any(|b| b.is_ascii_control()) {
            return None;
        }
        let (key, raw) = line.split_once(':')?;
        let value = raw.trim_matches(' ');
        if key.eq_ignore_ascii_case("Host") {
            if host || value != HOST {
                return None;
            }
            host = true;
        } else if key.eq_ignore_ascii_case("Port") {
            if listener.is_some() || value.len() > 5 || !value.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            listener = Some(value.parse().ok()?);
        } else if key.eq_ignore_ascii_case("Infohash") {
            authorized |= matches(value, topic)?;
        } else if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return None;
        }
    }
    listener.filter(|port| host && authorized && *port >= 1024)
}
