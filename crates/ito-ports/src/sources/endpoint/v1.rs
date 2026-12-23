//! Frozen spelling and tier rules for version 1 source attachments.
//! A change to this grammar requires a new format and a separate decoder.

use core::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use super::SourceKind;

pub(in crate::sources) fn tier(kind: SourceKind, tier: u16) -> bool {
    match kind {
        SourceKind::Tracker => tier < 128,
        SourceKind::WebSeed | SourceKind::HttpSeed | SourceKind::ExplicitPeer => tier == 0,
    }
}

pub(in crate::sources) fn valid(kind: SourceKind, value: &str) -> bool {
    if !value
        .bytes()
        .all(|b| b.is_ascii_graphic() && !matches!(b, b'#' | b'\\' | b'"' | b'<' | b'>'))
    {
        return false;
    }
    if kind == SourceKind::ExplicitPeer {
        return value
            .parse::<SocketAddr>()
            .is_ok_and(|socket| socket.port() != 0 && !value.contains('%'));
    }
    let Some((scheme, rest)) = value.split_once("://") else {
        return false;
    };
    let udp = scheme.eq_ignore_ascii_case("udp");
    if !(scheme.eq_ignore_ascii_case("http")
        || scheme.eq_ignore_ascii_case("https")
        || (udp && kind == SourceKind::Tracker))
    {
        return false;
    }
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains(['%', '@']) {
        return false;
    }
    let port = if let Some(address) = authority.strip_prefix('[') {
        let Some((ip, suffix)) = address.split_once(']') else {
            return false;
        };
        if ip.parse::<Ipv6Addr>().is_err() {
            return false;
        }
        if suffix.is_empty() {
            None
        } else if let Some(port) = suffix.strip_prefix(':') {
            Some(port)
        } else {
            return false;
        }
    } else {
        let (name, port) = authority
            .split_once(':')
            .map_or((authority, None), |(name, p)| (name, Some(p)));
        if !host(name) {
            return false;
        }
        port
    };
    if let Some(port) = port {
        if !port.bytes().all(|b| b.is_ascii_digit()) || !port.parse::<u16>().is_ok_and(|p| p != 0) {
            return false;
        }
    } else if udp {
        return false;
    }
    let mut bytes = rest.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%'
            && !(bytes.next().is_some_and(|x| x.is_ascii_hexdigit())
                && bytes.next().is_some_and(|x| x.is_ascii_hexdigit()))
        {
            return false;
        }
    }
    true
}

fn host(name: &str) -> bool {
    if name.parse::<Ipv4Addr>().is_ok() {
        return true;
    }
    let name = name.strip_suffix('.').unwrap_or(name);
    // Disallow ambiguous numeric aliases such as 127.1 or 0x7f000001.
    if name.rsplit('.').next().is_none_or(|last| {
        last.bytes().all(|b| b.is_ascii_digit())
            || last.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("0x"))
    }) {
        return false;
    }
    name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}
