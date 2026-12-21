//! Rebuild every field using the domain constructors. Unknown bits and
//! partial budgets cannot be treated as a more permissive default.

use crate::{Result, StoreError};
use ito_domain::{
    NetworkCapabilities, NetworkConditions, NetworkLimits, NetworkPolicy, NetworkSettings,
    NetworkVersion,
};
use ito_ports::store::StoreEpoch;
use rusqlite::{Connection, Row, params};

fn flag(row: &Row<'_>, column: &str) -> Result<bool> {
    match row.get::<_, u8>(column)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(StoreError::Corrupt),
    }
}

fn settings(row: &Row<'_>) -> Result<NetworkSettings> {
    let features =
        NetworkCapabilities::from_bits(row.get("capabilities")?).ok_or(StoreError::Corrupt)?;
    match (
        row.get("connection_limit")?,
        row.get("download_limit")?,
        row.get("upload_limit")?,
    ) {
        (None, None, None) if features == NetworkCapabilities::NONE => Ok(NetworkSettings::CLOSED),
        (Some(connections), Some(download), Some(upload)) => {
            NetworkLimits::new(connections, download, upload)
                .and_then(|limits| NetworkSettings::new(features, limits))
                .ok_or(StoreError::Corrupt)
        }
        _ => Err(StoreError::Corrupt),
    }
}

pub(super) fn load(db: &Connection) -> Result<NetworkPolicy> {
    let mut query = db.prepare_cached(
        "SELECT p.*, (SELECT store_epoch FROM store_meta WHERE singleton=1) AS active_epoch
         FROM network_policy p LIMIT 2",
    )?;
    let mut rows = query.query([])?;
    let row = rows.next()?.ok_or(StoreError::Corrupt)?;
    if row.get::<_, u64>("singleton")? != 1
        || row.get::<_, u64>("store_epoch")? != row.get::<_, u64>("active_epoch")?
    {
        return Err(StoreError::Corrupt);
    }
    let network_version =
        NetworkVersion::new(row.get("network_version")?).ok_or(StoreError::Corrupt)?;
    let conditions = NetworkConditions {
        metered: flag(row, "metered")?,
        low_battery: flag(row, "low_battery")?,
        paused: flag(row, "paused")?,
        switching: flag(row, "switching")?,
    };
    let policy = NetworkPolicy::rebuild(network_version, settings(row)?, conditions)
        .ok_or(StoreError::Corrupt)?;
    if rows.next()?.is_some() {
        return Err(StoreError::Corrupt);
    }
    Ok(policy)
}

pub(super) fn replace(
    db: &Connection,
    previous: StoreEpoch,
    active: StoreEpoch,
    policy: &NetworkPolicy,
) -> Result<()> {
    let settings = policy.settings();
    let limits = settings.limits();
    let conditions = policy.conditions();
    let changed = db.execute(
        "UPDATE network_policy SET store_epoch=?1, network_version=?2, capabilities=?3,
            connection_limit=?4, download_limit=?5, upload_limit=?6,
            metered=?7, low_battery=?8, paused=?9, switching=?10
         WHERE singleton=1 AND store_epoch=?11",
        params![
            active.get(),
            policy.network_version().get(),
            settings.capabilities().bits(),
            limits.map(NetworkLimits::connections),
            limits.map(NetworkLimits::download),
            limits.map(NetworkLimits::upload),
            conditions.metered,
            conditions.low_battery,
            conditions.paused,
            conditions.switching,
            previous.get(),
        ],
    )?;
    if changed != 1 || &load(db)? != policy {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
