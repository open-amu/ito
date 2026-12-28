//! A grant never overrides the actual listener, proxy or address families.
//! Revalidate the driver's identity even for a replacement route.

use ito_domain::NetworkCapability;
use ito_engine::network::tracker_families;
use ito_ports::network::{
    Announce, MAX_TRACKER_PEERS, NetworkAction, TrackerError, TrackerEvent, TrackerIdentity,
    TrackerProtocol,
};

pub(super) fn prepare(
    action: &NetworkAction,
    protocol: TrackerProtocol,
    identity: &TrackerIdentity,
    event: TrackerEvent,
) -> Result<Announce, TrackerError> {
    let caps = action.settings().capabilities();
    if identity.proxy.is_some() != caps.contains(NetworkCapability::Proxy)
        || identity.port.is_some() != caps.contains(NetworkCapability::Listen)
        || identity
            .port
            .is_some_and(|port| port.get() < 1024 || identity.proxy.is_some())
    {
        return Err(TrackerError::Forbidden);
    }
    Ok(Announce {
        privacy: action.context.privacy,
        port: identity.port,
        proxy: identity.proxy,
        families: tracker_families(caps, protocol, identity.families)
            .ok_or(TrackerError::Forbidden)?,
        protocol,
        event,
        info_hash: identity.info_hash,
        peer_id: identity.peer_id,
        key: identity.key,
        uploaded: identity.uploaded,
        downloaded: identity.downloaded,
        left: identity.left,
        num_want: u16::try_from(MAX_TRACKER_PEERS).expect("protocol limit"),
    })
}
