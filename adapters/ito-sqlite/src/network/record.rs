//! Rebuild every field using the domain constructors. Unknown bits and
//! partial budgets cannot be treated as a more permissive default.

use crate::{Result, StoreError};
use ito_domain::{
    NetworkCapabilities, NetworkConditions, NetworkLimits, NetworkPolicy, NetworkSettings,
    NetworkVersion,
};
use ito_ports::store::StoreEpoch;
use rusqlite::{Connection, Row, params};
use std::num::NonZeroU8;

// NULL belongs exclusively to a closed setting. The unbounded tag sorts
// above every finite value, including every rate stored by older versions.
const UNBOUNDED: u32 = u32::MAX;

pub(super) fn rate(
    limits: Option<NetworkLimits>,
    direction: fn(NetworkLimits) -> Option<u32>,
) -> Option<u32> {
    limits.map(|value| direction(value).unwrap_or(UNBOUNDED))
}

pub(super) fn validate_rates(db: &Connection) -> Result<()> {
    // Preflight precedes the rewrite. A damaged earlier profile must not
    // turn an out-of-range integer into a valid unbounded grant.
    let version: i32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 17 && db.prepare(
        "SELECT 1 FROM network_policy WHERE ?1 IN (download_limit,upload_limit)
         UNION ALL SELECT 1 FROM network_sessions WHERE ?1 IN
         (download_limit,upload_limit,session_download,session_upload,overlap_download,overlap_upload)",
    )?.exists([UNBOUNDED])? {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(super) fn flag(row: &Row<'_>, column: &str) -> Result<bool> {
    match row.get::<_, u8>(column)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(StoreError::Corrupt),
    }
}

pub(super) fn settings(row: &Row<'_>, columns: [&str; 4]) -> Result<NetworkSettings> {
    let features =
        NetworkCapabilities::from_bits(row.get(columns[0])?).ok_or(StoreError::Corrupt)?;
    let number = |name: &str| -> Result<Option<u32>> {
        row.get::<_, Option<i64>>(name)?
            .map(|value| u32::try_from(value).map_err(|_| StoreError::Corrupt))
            .transpose()
    };
    let bound = |value| (value != UNBOUNDED).then_some(value);
    let effective = number(columns[1])?;
    let request = if columns[1] == "connection_limit" {
        // Only formats before v17 lack this column. A NULL on an open
        // policy is corrupt even if the effective count is positive.
        match number("requested_connections") {
            Err(StoreError::Database(rusqlite::Error::InvalidColumnName(_))) => effective,
            value => value?,
        }
    } else {
        effective
    };
    match (request, effective, number(columns[2])?, number(columns[3])?) {
        (None, None, None, None) if features == NetworkCapabilities::NONE => {
            Ok(NetworkSettings::CLOSED)
        }
        (Some(connections), Some(actual), Some(download), Some(upload))
            if actual <= connections =>
        {
            NetworkLimits::new(Some(connections), bound(download), bound(upload))
                .map(|limits| limits.with_handle_limit(actual))
                .and_then(|limits| NetworkSettings::new(features, limits))
                .ok_or(StoreError::Corrupt)
        }
        _ => Err(StoreError::Corrupt),
    }
}

pub(super) fn decode(row: &Row<'_>) -> Result<NetworkPolicy> {
    let network_version =
        NetworkVersion::new(row.get("network_version")?).ok_or(StoreError::Corrupt)?;
    let conditions = NetworkConditions {
        metered: flag(row, "metered")?,
        low_battery: flag(row, "low_battery")?,
        paused: flag(row, "paused")?,
        switching: flag(row, "switching")?,
    };
    let policy_settings = settings(
        row,
        [
            "capabilities",
            "connection_limit",
            "download_limit",
            "upload_limit",
        ],
    )?;
    // The preflight validator also reads the verified v11–v13 schema
    // before migration. Only those schemas lack the divisor column.
    let budget_shares = match row.get::<_, u8>("budget_shares") {
        Ok(value) => NonZeroU8::new(value).ok_or(StoreError::Corrupt)?,
        Err(rusqlite::Error::InvalidColumnName(_)) => NonZeroU8::MIN,
        Err(error) => return Err(error.into()),
    };
    NetworkPolicy::rebuild_shared(network_version, policy_settings, conditions, budget_shares)
        .ok_or(StoreError::Corrupt)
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
    let policy = decode(row)?;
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
            metered=?7, low_battery=?8, paused=?9, switching=?10, budget_shares=?12, requested_connections=?13
         WHERE singleton=1 AND store_epoch=?11",
        params![
            active.get(),
            policy.network_version().get(),
            settings.capabilities().bits(),
            limits.map(NetworkLimits::connections),
            rate(limits, NetworkLimits::download),
            rate(limits, NetworkLimits::upload),
            conditions.metered,
            conditions.low_battery,
            conditions.paused,
            conditions.switching,
            previous.get(),
            policy.budget_shares().get(),
            limits.map(NetworkLimits::requested_connections),
        ],
    )?;
    if changed != 1 || &load(db)? != policy {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
