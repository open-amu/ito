//! Persist the original eligibility decision in stable capability order.
//! A rebuild must reproduce every reason, not merely the resulting bitset.

use crate::{Result, StoreError, network::record};
use ito_domain::{
    EffectiveNetwork, NetworkCapabilities, NetworkCapability, NetworkContext, NetworkDenial,
    NetworkSettings, SourcePrivacy,
};
use ito_ports::network::NetworkPhase;
use rusqlite::Row;

pub(super) fn privacy(source: SourcePrivacy) -> &'static str {
    match source {
        SourcePrivacy::Unknown => "unknown",
        SourcePrivacy::DeclaredPublic => "declared",
        SourcePrivacy::Public => "public",
        SourcePrivacy::Private => "private",
    }
}

pub(super) fn context(row: &Row<'_>) -> Result<NetworkContext> {
    let mask =
        |column: &str| NetworkCapabilities::from_bits(row.get(column)?).ok_or(StoreError::Corrupt);
    Ok(NetworkContext {
        build: mask("build_mask")?,
        driver: mask("driver_mask")?,
        probe: mask("probe_mask")?,
        source: mask("source_mask")?,
        user: mask("user_mask")?,
        privacy: match row.get::<_, String>("privacy")?.as_str() {
            "unknown" => SourcePrivacy::Unknown,
            "declared" => SourcePrivacy::DeclaredPublic,
            "public" => SourcePrivacy::Public,
            "private" => SourcePrivacy::Private,
            _ => return Err(StoreError::Corrupt),
        },
        output_authorized: record::flag(row, "output_authorized")?,
    })
}

pub(super) fn decision(effective: &EffectiveNetwork) -> [u8; NetworkCapability::ALL.len()] {
    use NetworkDenial::*;
    NetworkCapability::ALL.map(|feature| match effective.denial(feature) {
        None => 0,
        Some(NotRequested) => 1,
        Some(Build) => 2,
        Some(Driver) => 3,
        Some(Probe) => 4,
        Some(Source) => 5,
        Some(Output) => 6,
        Some(User) => 7,
        Some(Metered) => 8,
        Some(LowBattery) => 9,
        Some(Paused) => 10,
        Some(Switching) => 11,
        Some(ProxyUnavailable) => 12,
        Some(ProxyRestriction) => 13,
        Some(Privacy) => 14,
        Some(RequiresListen) => 15,
        Some(RequiresLocalNetwork) => 16,
        Some(RequiresPeerTransport) => 17,
        Some(Handles) => 18,
    })
}

pub(super) fn observation(row: &Row<'_>) -> Result<(NetworkPhase, NetworkSettings)> {
    let phase = match row.get::<_, String>("phase")?.as_str() {
        "pending" => NetworkPhase::Pending,
        "confirmed" => NetworkPhase::Confirmed,
        "unverified" => NetworkPhase::Unverified,
        _ => return Err(StoreError::Corrupt),
    };
    let overlap = record::settings(
        row,
        [
            "overlap_mask",
            "overlap_connections",
            "overlap_download",
            "overlap_upload",
        ],
    )?;
    Ok((phase, overlap))
}
