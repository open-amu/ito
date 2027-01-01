//! Validate the exact origin before connecting. DNS answers are checked as
//! a set, then one numeric destination is pinned for the whole transaction.

mod site;
pub use site::{TrackerSpelling, check_tracker_edit, tracker_site};

use super::{Result, TrackerError, TrackerProtocol};
use ito_domain::AddressScope;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

/// Upper bound for a complete trusted IPv4 answer, before deduplication.
pub const MAX_DNS_ANSWERS: usize = 16;

/// Profile-local, trusted IPv4 cache. Never initiate a blocking DNS lookup,
/// use search suffixes or truncate a result to fit the buffer. The caller
/// does not fall back to system DNS on a miss.
pub trait Resolver: Send + Sync {
    /// Write the complete current record set, returning the number of entries.
    /// `Ok(0)` confirms the host has no IPv4 address and counts as a site
    /// failure. Return [TrackerError::Busy] while a lookup is pending,
    /// [TrackerError::Unavailable] for a miss or a failed lookup and
    /// [TrackerError::Limit] for an oversized result.
    fn lookup(&self, host: &str, answers: &mut [Ipv4Addr; MAX_DNS_ANSWERS]) -> Result<usize>;
}

pub(super) struct Endpoint<'a> {
    pub(super) authority: &'a str,
    pub(super) target: &'a str,
    pub(super) host: &'a str,
    port: u16,
}

// The address clock and both encoders must agree about bytes added to
// or omitted from the supplied request target.
pub(super) fn http_target(target: &str) -> (&'static str, &'static str) {
    let prefix = if target.starts_with('/') { "" } else { "/" };
    let suffix = match target.split_once('?') {
        None => "?",
        Some((_, query)) if !query.is_empty() && !query.ends_with('&') => "&",
        Some(_) => "",
    };
    (prefix, suffix)
}

pub(super) fn udp_target(target: &str) -> &str {
    if target == "/announce" { "" } else { target }
}

impl<'a> Endpoint<'a> {
    pub(super) fn parse(url: &'a str, protocol: TrackerProtocol) -> Result<Self> {
        let (actual, authority, target) = site::split(url)?;
        if actual != protocol {
            return Err(TrackerError::Forbidden);
        }
        Self::origin(protocol, authority, target)
    }

    fn origin(protocol: TrackerProtocol, authority: &'a str, target: &'a str) -> Result<Self> {
        if authority.starts_with('[') {
            return Err(TrackerError::Forbidden);
        }
        let (host, port) = match authority.split_once(':') {
            Some((host, raw)) => (host, raw.parse().map_err(|_| TrackerError::Invalid)?),
            None if protocol == TrackerProtocol::Http => (authority, 80),
            None if protocol == TrackerProtocol::Https => (authority, 443),
            None => return Err(TrackerError::Invalid),
        };
        if port < 1024
            && !matches!(
                (port, protocol),
                (80, TrackerProtocol::Http) | (443, TrackerProtocol::Https)
            )
        {
            return Err(TrackerError::Forbidden);
        }
        if let Some((_, query)) = target.split_once('?') {
            check_query(query)?;
        }
        Ok(Self {
            authority,
            target,
            host,
            port,
        })
    }

    pub(super) fn resolve(&self, resolver: Option<&dyn Resolver>) -> Result<Option<SocketAddrV4>> {
        if let Ok(ip) = self.host.parse::<Ipv4Addr>() {
            return checked(ip, self.port).map(Some);
        }
        let name = self.host.trim_end_matches('.');
        let suffix = name.rsplit_once('.').ok_or(TrackerError::Forbidden)?.1;
        if ["local", "localhost", "onion"]
            .iter()
            .any(|s| s.eq_ignore_ascii_case(suffix))
        {
            return Err(TrackerError::Forbidden);
        }
        let resolver = resolver.ok_or(TrackerError::Unavailable)?;
        let mut addresses = [Ipv4Addr::UNSPECIFIED; MAX_DNS_ANSWERS];
        let count = resolver
            .lookup(self.host, &mut addresses)
            .map_err(|error| match error {
                TrackerError::Busy | TrackerError::Cancelled | TrackerError::Limit => error,
                _ => TrackerError::Unavailable,
            })?;
        let answers = addresses.get(..count).ok_or(TrackerError::Limit)?;
        for &ip in answers {
            checked(ip, self.port)?;
        }
        Ok(answers.first().map(|ip| SocketAddrV4::new(*ip, self.port)))
    }
}

fn checked(ip: Ipv4Addr, port: u16) -> Result<SocketAddrV4> {
    if AddressScope::classify(ip.into()) != AddressScope::Global {
        return Err(TrackerError::Forbidden);
    }
    Ok(SocketAddrV4::new(ip, port))
}

pub(super) fn verify_peer(expected: SocketAddrV4, actual: SocketAddr) -> Result<()> {
    if actual != SocketAddr::V4(expected)
        || AddressScope::classify(actual.ip()) != AddressScope::Global
    {
        return Err(TrackerError::Forbidden);
    }
    Ok(())
}

// Credentials may use the query, but cannot set or shadow wire fields.
fn check_query(query: &str) -> Result<()> {
    for field in query.split(['&', ';']) {
        let key = field.split_once('=').map_or(field, |(name, _)| name);
        if key.contains('%')
            || [
                "info_hash",
                "peer_id",
                "port",
                "uploaded",
                "downloaded",
                "left",
                "event",
                "ip",
                "ipv4",
                "ipv6",
                "key",
                "numwant",
                "compact",
                "no_peer_id",
                "trackerid",
            ]
            .iter()
            .any(|name| name.eq_ignore_ascii_case(key))
        {
            return Err(TrackerError::Invalid);
        }
    }
    Ok(())
}
