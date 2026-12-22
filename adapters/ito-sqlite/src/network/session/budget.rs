//! The activation transaction owns the profile reservation. A pending
//! withdrawal cannot unlock a new grant until the full barrier confirms it.

use crate::{Result, StoreError};
use ito_domain::{
    NetworkCapability::{
        Dht, HttpTracker, HttpsTracker, Listen, LocalDiscovery, OutboundTcp, Pex, UdpTracker,
    },
    NetworkLimits,
};
use ito_ports::network::{NetworkPhase, NetworkRecord, NetworkStage};
use rusqlite::Connection;

pub(super) fn validate(db: &Connection) -> Result<()> {
    if db
        .prepare("SELECT 1 FROM tracker_budget_exceeded")?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(super) fn check(db: &Connection, next: &NetworkRecord) -> Result<()> {
    let action = &next.action;
    if next.phase != NetworkPhase::Pending || !matches!(action.stage, NetworkStage::Activate(_)) {
        return Ok(());
    }
    let physical = action.settings();
    let caps = physical.capabilities();
    if !caps.contains(Listen)
        && (!caps.contains(OutboundTcp)
            || !(caps.contains(LocalDiscovery)
                || caps.contains(HttpTracker)
                || caps.contains(HttpsTracker)
                || caps.contains(Dht)
                || caps.contains(Pex)
                || caps.contains(UdpTracker)))
    {
        return Ok(());
    }
    // The confirmed intersection on this binding is being replaced, not
    // joined by a second allocation. All other live bindings still count.
    let used = db
        .prepare_cached(
            "SELECT coalesce(sum(session_connections),0),
                coalesce(sum(session_download),0),coalesce(sum(session_upload),0)
         FROM tracker_allocations WHERE binding_id<>?1",
        )?
        .query_row([action.binding.id.get()], |row| {
            Ok([row.get(0)?, row.get(1)?, row.get(2)?])
        })?;
    let requested = physical.limits().ok_or(StoreError::Corrupt)?;
    let profile = action
        .policy
        .settings()
        .limits()
        .ok_or(StoreError::Corrupt)?;
    if !fits(profile, requested, used) {
        return Err(StoreError::QuotaExceeded);
    }
    Ok(())
}

fn fits(profile: NetworkLimits, requested: NetworkLimits, used: [u64; 3]) -> bool {
    let limits = |v: NetworkLimits| [v.connections(), v.download(), v.upload()];
    used.into_iter()
        .zip(limits(requested))
        .zip(limits(profile))
        .all(|((allocated, add), max)| {
            allocated
                .checked_add(u64::from(add))
                .is_some_and(|sum| sum <= u64::from(max))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exact_fit_is_allowed_but_one_more_connection_or_byte_in_either_direction_is_not() {
        let profile = NetworkLimits::new(8, 16384, 4096).expect("profile");
        let request = NetworkLimits::new(3, 12384, 3096).expect("slice");
        let remaining = [5, 4000, 1000];
        assert!(fits(profile, request, remaining));
        for index in 0..3 {
            let mut used = remaining;
            used[index] += 1;
            assert!(!fits(profile, request, used));
            used[index] = u64::MAX;
            assert!(!fits(profile, request, used));
        }
    }
}
