//! Existing sources keep their authenticated slot even when the current
//! transport rejects them. New tracker addresses must pass its origin checks.

use super::{Endpoint, Ipv4Addr, Result, TrackerError, TrackerProtocol};
use ito_ports::sources::{MAX_SOURCE_BYTES, SourceKind};
use std::ops::Range;

pub(super) fn split(url: &str) -> Result<(TrackerProtocol, &str, &str)> {
    if url.len() > MAX_SOURCE_BYTES {
        return Err(TrackerError::Limit);
    }
    if !SourceKind::Tracker.accepts_endpoint(url) {
        return Err(TrackerError::Invalid);
    }
    let (scheme, rest) = url.split_once("://").ok_or(TrackerError::Invalid)?;
    let protocol = [
        ("http", TrackerProtocol::Http),
        ("https", TrackerProtocol::Https),
        ("udp", TrackerProtocol::Udp),
    ]
    .into_iter()
    .find_map(|(name, protocol)| scheme.eq_ignore_ascii_case(name).then_some(protocol))
    .ok_or(TrackerError::Invalid)?;
    let (authority, target) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    Ok((protocol, authority, target))
}

fn domain(authority: &str) -> &str {
    if authority.starts_with('[') {
        return "";
    }
    let host = authority
        .split_once(':')
        .map_or(authority, |(host, _)| host);
    let name = host.trim_end_matches('.');
    if name.contains('.') && name.parse::<Ipv4Addr>().is_err() {
        name
    } else {
        ""
    }
}

/// Offsets into the caller's own input for comparing tracker intervals.
/// This contains no host or request bytes and never authorizes a request.
///
/// ```
/// use ito_tracker::tracker_site;
/// let (_, _, spelling) = tracker_site("https://site.invalid").expect("valid");
/// assert_eq!(spelling.expect("origin").port(), 443);
/// ```
/// ```compile_fail
/// use ito_tracker::TrackerSpelling;
/// fn redirect(site: &mut TrackerSpelling) { site.port = 80; }
/// ```
pub struct TrackerSpelling {
    host: Range<usize>,
    port: u16,
    prefix: &'static str,
    target: Range<usize>,
    suffix: &'static str,
}

impl TrackerSpelling {
    /// ASCII host without its final dot. Compare case-insensitively.
    pub fn host(&self) -> Range<usize> {
        self.host.clone()
    }

    /// Effective numeric port, including any protocol default.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Fixed punctuation around the case-sensitive input bytes used
    /// before HTTP announce fields or in the UDP URLData option.
    pub fn target(&self) -> (&'static str, Range<usize>, &'static str) {
        (self.prefix, self.target.clone(), self.suffix)
    }
}

/// Read a tracker domain, protocol and timing offsets without network access.
/// Literal addresses and single labels have an empty domain. A stored origin
/// rejected by the transport still has a slot, without timing offsets.
pub fn tracker_site(url: &str) -> Result<(&str, TrackerProtocol, Option<TrackerSpelling>)> {
    let (protocol, authority, target) = split(url)?;
    let name = domain(authority);
    let Ok(origin) = Endpoint::origin(protocol, authority, target) else {
        return Ok((name, protocol, None));
    };
    let start = url
        .len()
        .checked_sub(target.len())
        .ok_or(TrackerError::Invalid)?;
    let host = start
        .checked_sub(authority.len())
        .ok_or(TrackerError::Invalid)?;
    let end = host
        .checked_add(origin.host.trim_end_matches('.').len())
        .ok_or(TrackerError::Invalid)?;
    let (prefix, target, suffix) = match protocol {
        TrackerProtocol::Http | TrackerProtocol::Https => {
            let (prefix, suffix) = super::http_target(target);
            (prefix, target, suffix)
        }
        TrackerProtocol::Udp => ("", super::udp_target(target), ""),
    };
    let target_end = start
        .checked_add(target.len())
        .ok_or(TrackerError::Invalid)?;
    let spelling = TrackerSpelling {
        host: host..end,
        port: origin.port,
        prefix,
        target: start..target_end,
        suffix,
    };
    Ok((name, protocol, Some(spelling)))
}

/// Check a proposed tracker before sealing. Supply the previous URL for a
/// private replacement. Matching the HTTPS origin cannot prove site issuance.
pub fn check_tracker_edit(url: &str, private: Option<&str>) -> Result<()> {
    let (protocol, authority, target) = split(url)?;
    let next = Endpoint::origin(protocol, authority, target)?;
    if let Some(previous) = private {
        let old = Endpoint::parse(previous, TrackerProtocol::Https)?;
        if protocol != TrackerProtocol::Https
            || old.port != next.port
            || domain(old.host).is_empty()
            || !old.host.eq_ignore_ascii_case(next.host)
        {
            return Err(TrackerError::Forbidden);
        }
    }
    Ok(())
}
