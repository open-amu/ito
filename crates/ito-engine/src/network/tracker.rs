//! Tracking requires a settled grant, not merely desired capabilities.

use core::net::SocketAddrV4;
use ito_domain::{
    AddressScope, NetworkCapability as Feature, SelectionKey, SelectionStatus, SourcePrivacy,
};
use ito_ports::network::{NetworkAction, NetworkSessionSnapshot, TrackerProtocol};

/// Require an authenticated site tracker for private metadata, authorized
/// IPv4 TCP and an applied selection. Re-evaluate after every external wait.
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

/// The public tracker profile never grants local, reserved or system ports.
pub fn tracker_peer(peer: &SocketAddrV4) -> bool {
    peer.port() >= 1024 && AddressScope::classify((*peer.ip()).into()) == AddressScope::Global
}
