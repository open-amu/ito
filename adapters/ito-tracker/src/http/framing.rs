//! Read exactly one bounded HTTP message. Reject conflicting lengths,
//! redirects, compression, header folding, chunk extensions and trailers.

use super::{MAX_BODY, Result, TrackerError, failure};
use std::io::{BufRead, Read};

const HEADER_BYTES: usize = 8192;
const CHUNK_OVERHEAD: usize = 8192;
const MAX_CHUNKS: usize = 512;

enum Framing {
    Close,
    Length(usize),
    Chunked,
}

pub(super) fn read(reader: &mut impl BufRead) -> Result<Vec<u8>> {
    let mut budget = HEADER_BYTES;
    let status = line(reader, &mut budget)?;
    let mut parts = status.split(' ');
    if !matches!(parts.next(), Some("HTTP/1.0" | "HTTP/1.1")) {
        return Err(TrackerError::Malformed);
    }
    match parts.next() {
        Some("200") => {}
        Some(code) if code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()) => {
            return Err(match code.as_bytes()[0] {
                b'3' => TrackerError::Forbidden,
                b'5' => TrackerError::Unavailable,
                _ => TrackerError::Rejected,
            });
        }
        _ => return Err(TrackerError::Malformed),
    }
    let mut frame = Framing::Close;
    loop {
        let field = line(reader, &mut budget)?;
        if field.is_empty() {
            break;
        }
        let (name, value) = field.split_once(':').ok_or(TrackerError::Malformed)?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(TrackerError::Malformed);
        }
        let value = value.trim_matches([' ', '\t']);
        if name.eq_ignore_ascii_case("content-length") {
            if !matches!(frame, Framing::Close)
                || value.is_empty()
                || !value.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(TrackerError::Malformed);
            }
            frame = Framing::Length(value.parse().map_err(|_| TrackerError::Limit)?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            if !matches!(frame, Framing::Close) || !value.eq_ignore_ascii_case("chunked") {
                return Err(TrackerError::Malformed);
            }
            frame = Framing::Chunked;
        } else if name.eq_ignore_ascii_case("content-encoding")
            && !value.eq_ignore_ascii_case("identity")
        {
            return Err(TrackerError::Malformed);
        }
    }
    let mut body = Vec::new();
    match frame {
        Framing::Close => {
            reader
                .take((MAX_BODY + 1) as u64)
                .read_to_end(&mut body)
                .map_err(failure)?;
            if body.len() > MAX_BODY {
                return Err(TrackerError::Limit);
            }
        }
        Framing::Length(length) => append(reader, &mut body, length)?,
        Framing::Chunked => chunks(reader, &mut body)?,
    }
    Ok(body)
}

fn line(reader: &mut impl BufRead, remaining: &mut usize) -> Result<String> {
    let mut raw = Vec::new();
    let consumed = reader
        .take(*remaining as u64)
        .read_until(b'\n', &mut raw)
        .map_err(failure)?;
    *remaining = remaining.checked_sub(consumed).ok_or(TrackerError::Limit)?;
    if !raw.ends_with(b"\r\n") {
        return Err(if *remaining == 0 {
            TrackerError::Limit
        } else {
            TrackerError::Malformed
        });
    }
    raw.truncate(consumed - 2);
    if !raw
        .iter()
        .all(|b| b.is_ascii_graphic() || matches!(b, b' ' | b'\t'))
    {
        return Err(TrackerError::Malformed);
    }
    String::from_utf8(raw).map_err(|_| TrackerError::Malformed)
}

fn append(reader: &mut impl BufRead, body: &mut Vec<u8>, length: usize) -> Result<()> {
    let start = body.len();
    let end = start
        .checked_add(length)
        .filter(|end| *end <= MAX_BODY)
        .ok_or(TrackerError::Limit)?;
    body.resize(end, 0);
    reader.read_exact(&mut body[start..]).map_err(failure)
}

fn chunks(reader: &mut impl BufRead, body: &mut Vec<u8>) -> Result<()> {
    let mut budget = CHUNK_OVERHEAD;
    for index in 0..=MAX_CHUNKS {
        let value = line(reader, &mut budget)?;
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(TrackerError::Malformed);
        }
        let length = usize::from_str_radix(&value, 16).map_err(|_| TrackerError::Limit)?;
        if index == MAX_CHUNKS && length != 0 {
            return Err(TrackerError::Limit);
        }
        append(reader, body, length)?;
        if !line(reader, &mut budget)?.is_empty() {
            return Err(TrackerError::Malformed);
        }
        if length == 0 {
            return Ok(());
        }
    }
    Err(TrackerError::Limit)
}
