//! Combine authorized sources only after rejecting stale network versions.
//! Bootstrap can change after publication, even on an equal confirmation.

use super::{Discovery, DiscoveryIssue, TaskStatus};
use crate::NetworkCapability::{Dht, Pex};
use ito_libtorrent::DhtStatus;
use ito_ports::network::PeerFamilies;
use std::time::Duration;

// Only the writer's own permitted families may supply evidence. An
// authorized working table wins over another that is still bootstrapping.
pub(super) fn health(
    families: PeerFamilies,
    [v4, v6]: [Option<DhtStatus>; 2],
) -> Option<DhtStatus> {
    use DhtStatus::{Active, Failed, Waiting};
    match families {
        PeerFamilies::Ipv4 => v4,
        PeerFamilies::Ipv6 => v6,
        PeerFamilies::Dual => match (v4, v6) {
            (Some(Active), _) | (_, Some(Active)) => Some(Active),
            (Some(Waiting), _) | (_, Some(Waiting)) => Some(Waiting),
            (Some(Failed), _) | (_, Some(Failed)) => Some(Failed),
            (None, None) => None,
        },
    }
}

// An open listener consumes a peer budget even without discovery. A
// tracker that has not authenticated cannot supply this evidence either.
pub(super) fn waiting(review: crate::EffectiveNetwork) -> Discovery {
    let caps = review.settings().capabilities();
    if caps.contains(Dht) || caps.contains(Pex) {
        Discovery::Waiting(Duration::ZERO)
    } else {
        Discovery::Off
    }
}

pub(super) fn current(status: &mut TaskStatus, dht: Option<DhtStatus>) {
    let Some(review) = status.network else { return };
    let unverified =
        status.authenticating || status.discovery == Discovery::Failed(DiscoveryIssue::Keys);
    let caps = review.settings().capabilities();
    if status.discovery != Discovery::Off {
        if status.pex && caps.contains(Pex) {
            status.discovery = Discovery::Active;
        } else if caps.contains(Dht) {
            status.discovery = combine(status, dht.unwrap_or(DhtStatus::Waiting));
        }
    }
    if unverified {
        status.network = None;
    }
}

fn combine(status: &TaskStatus, dht: DhtStatus) -> Discovery {
    if dht == DhtStatus::Active {
        return Discovery::Active;
    }
    match status.discovery {
        Discovery::Off => Discovery::Off,
        Discovery::Active => Discovery::Active,
        Discovery::Waiting(delay) if !delay.is_zero() || status.authenticating => {
            Discovery::Waiting(delay)
        }
        Discovery::Waiting(_) | Discovery::Failed(_) if dht == DhtStatus::Waiting => {
            Discovery::Waiting(Duration::ZERO)
        }
        Discovery::Failed(issue) => Discovery::Failed(issue),
        Discovery::Waiting(_) => Discovery::Failed(DiscoveryIssue::Dht),
    }
}

#[cfg(test)]
mod tests;
