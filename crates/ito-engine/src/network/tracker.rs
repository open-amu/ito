//! Tracking requires a settled grant, not merely desired capabilities.

use ito_domain::{
    NetworkCapabilities, NetworkCapability as Feature, SelectionKey, SelectionStatus, SourcePrivacy,
};
use ito_ports::network::{
    NetworkAction, NetworkSessionSnapshot, PeerFamilies, TrackerError, TrackerProtocol,
};

/// Only a site failure allows a second private tracker. The scheduler
/// first excludes an isolated timeout on the current route.
/// Local contention, missing authorization and cancellation leave it pinned.
pub fn tracker_failed(error: TrackerError) -> bool {
    match error {
        TrackerError::Unavailable
        | TrackerError::Timeout
        | TrackerError::ConnectTimeout
        | TrackerError::Malformed
        | TrackerError::Rejected => true,
        TrackerError::Forbidden
        | TrackerError::KeyUnavailable
        | TrackerError::RouteUnavailable
        | TrackerError::TrustUnavailable
        | TrackerError::Busy
        | TrackerError::Invalid
        | TrackerError::Limit
        | TrackerError::Cancelled => false,
    }
}

/// Require an authenticated site tracker for private metadata, authorized
/// outbound TCP and an applied selection. Re-evaluate after every external wait.
pub fn tracker_selection(
    snapshot: &NetworkSessionSnapshot,
    action: &NetworkAction,
    protocol: TrackerProtocol,
) -> Option<SelectionKey> {
    let task = &snapshot.facts.task;
    let caps = action.settings().capabilities();
    let tracker = match protocol {
        TrackerProtocol::Http => Feature::HttpTracker,
        TrackerProtocol::Https => Feature::HttpsTracker,
        TrackerProtocol::Udp => Feature::UdpTracker,
    };
    let source_allowed = match action.context.privacy {
        SourcePrivacy::Public => true,
        SourcePrivacy::Private => protocol == TrackerProtocol::Https,
        SourcePrivacy::Unknown | SourcePrivacy::DeclaredPublic => false,
    };
    if snapshot.policy != action.policy
        || !snapshot.status.covers(action)
        || !action.permitted(&snapshot.facts)
        || !source_allowed
        || !caps.contains(Feature::OutboundTcp)
        || !caps.contains(tracker)
        || (caps.contains(Feature::Proxy) && protocol == TrackerProtocol::Udp)
    {
        return None;
    }
    match task.selection()? {
        SelectionStatus::Confirmed(selection) => Some(selection),
        SelectionStatus::Pending(_) => None,
    }
}

/// The current tracker transport is IPv4. HTTP(S) can also return peers6,
/// but UDP compact records use the tracker socket's own address family.
/// Never let a direct-only candidate escape the required proxy route.
pub fn tracker_families(
    caps: NetworkCapabilities,
    protocol: TrackerProtocol,
    observed: PeerFamilies,
) -> Option<PeerFamilies> {
    let ipv6 = caps.contains(Feature::Ipv6);
    let proxy = caps.contains(Feature::Proxy);
    if (observed != PeerFamilies::Ipv4) != ipv6
        || (ipv6 && (!caps.contains(Feature::Listen) || proxy))
        || (proxy && protocol == TrackerProtocol::Udp)
    {
        return None;
    }
    if protocol == TrackerProtocol::Udp {
        return (observed != PeerFamilies::Ipv6).then_some(PeerFamilies::Ipv4);
    }
    Some(observed)
}
