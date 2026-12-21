//! Only the local fixture's fixed-length compact response is supported.
//! No redirects, name resolution, proxy, automatic retries or remote URLs.

use super::{DriverError, MAX_PEERS, Result};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_RESPONSE: usize = 2048;

pub(super) fn announce(port: u16, topic: [u8; 20]) -> Result<Vec<u16>> {
    if port == 0 {
        return Err(DriverError::Invalid);
    }
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let start = Instant::now();
    let remaining = || {
        TIMEOUT
            .checked_sub(start.elapsed())
            .filter(|t| !t.is_zero())
            .ok_or(DriverError::Pending)
    };
    let mut socket =
        TcpStream::connect_timeout(&address, TIMEOUT).map_err(|_| DriverError::Pending)?;
    let mut hash = String::with_capacity(60);
    for byte in topic {
        use std::fmt::Write;
        write!(hash, "%{byte:02X}").map_err(|_| DriverError::Invalid)?;
    }
    socket
        .set_write_timeout(Some(remaining()?))
        .map_err(|_| DriverError::Pending)?;
    let request = format!(
        "GET /announce?info_hash={hash}&compact=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    socket
        .write_all(request.as_bytes())
        .map_err(|_| DriverError::Pending)?;
    let mut buffer = [0; MAX_RESPONSE + 1];
    let mut used = 0;
    loop {
        socket
            .set_read_timeout(Some(remaining()?))
            .map_err(|_| DriverError::Pending)?;
        let count = socket
            .read(&mut buffer[used..])
            .map_err(|_| DriverError::Pending)?;
        if count == 0 {
            return response(&buffer[..used]);
        }
        used += count;
        if used > MAX_RESPONSE {
            return Err(DriverError::Invalid);
        }
    }
}

fn decimal(input: &[u8]) -> Result<usize> {
    if input.is_empty()
        || (input.len() > 1 && input[0] == b'0')
        || !input.iter().all(u8::is_ascii_digit)
    {
        return Err(DriverError::Invalid);
    }
    std::str::from_utf8(input)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or(DriverError::Invalid)
}

pub(super) fn response(bytes: &[u8]) -> Result<Vec<u16>> {
    if bytes.len() > MAX_RESPONSE {
        return Err(DriverError::Invalid);
    }
    let boundary = bytes
        .windows(4)
        .position(|s| s == b"\r\n\r\n")
        .ok_or(DriverError::Invalid)?;
    let (head, tail) = bytes.split_at(boundary);
    let mut headers = std::str::from_utf8(head)
        .map_err(|_| DriverError::Invalid)?
        .split("\r\n");
    if headers.next() != Some("HTTP/1.1 200 OK") {
        return Err(DriverError::Unauthorized);
    }
    let body = &tail[4..];
    let mut sized = false;
    for header in headers {
        let (key, value) = header.split_once(": ").ok_or(DriverError::Invalid)?;
        if key.eq_ignore_ascii_case("Content-Length") && !sized {
            sized = decimal(value.as_bytes())? == body.len();
            if !sized {
                return Err(DriverError::Invalid);
            }
        } else if !key.eq_ignore_ascii_case("Connection") || !value.eq_ignore_ascii_case("close") {
            return Err(DriverError::Invalid);
        }
    }
    if !sized {
        return Err(DriverError::Invalid);
    }
    compact(body)
}

fn compact(body: &[u8]) -> Result<Vec<u16>> {
    let fields = body
        .strip_prefix(b"d8:intervali")
        .and_then(|b| b.strip_suffix(b"e"))
        .ok_or(DriverError::Invalid)?;
    let end = fields
        .iter()
        .position(|b| *b == b'e')
        .ok_or(DriverError::Invalid)?;
    if decimal(&fields[..end])? == 0 {
        return Err(DriverError::Invalid);
    }
    let field = fields[end..]
        .strip_prefix(b"e5:peers")
        .ok_or(DriverError::Invalid)?;
    let split = field
        .iter()
        .position(|b| *b == b':')
        .ok_or(DriverError::Invalid)?;
    let payload = &field[split + 1..];
    if decimal(&field[..split])? != payload.len()
        || !payload.len().is_multiple_of(6)
        || !(1..=MAX_PEERS).contains(&(payload.len() / 6))
    {
        return Err(DriverError::Invalid);
    }
    payload
        .as_chunks::<6>()
        .0
        .iter()
        .map(|peer| {
            if peer[..4] != Ipv4Addr::LOCALHOST.octets() {
                return Err(DriverError::Unauthorized);
            }
            Ok(u16::from_be_bytes([peer[4], peer[5]]))
        })
        .collect()
}
