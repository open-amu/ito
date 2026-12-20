//! Quotas count durable reservations, including tasks still draining after removal.

use ito_ports::service::PrincipalId;
use rusqlite::{Connection, params};

use crate::{Result, SqliteStore, StoreError};

impl SqliteStore {
    /// Configure a host-side limit for new reservations by a known principal.
    /// No limit applies until configured. Lowering it never evicts a writer.
    pub fn set_claim_limit(&self, principal: PrincipalId, maximum: Option<u32>) -> Result<()> {
        self.writer.transact(move |db| {
            let principal = i64::try_from(principal.get())?;
            if let Some(limit) = maximum {
                let count = db.execute(
                    "INSERT INTO claim_limits(principal_id, maximum) VALUES (?1,?2)
                     ON CONFLICT(principal_id) DO UPDATE SET maximum=excluded.maximum",
                    params![principal, limit],
                )?;
                if count != 1 {
                    return Err(StoreError::Corrupt);
                }
            } else {
                db.execute(
                    "DELETE FROM claim_limits WHERE principal_id=?1",
                    [principal],
                )?;
                check_absent(db, principal)?;
            }
            Ok(())
        })
    }
}

fn check_absent(db: &Connection, principal: i64) -> Result<()> {
    if db
        .prepare_cached("SELECT 1 FROM claim_limits WHERE principal_id=?1")?
        .exists([principal])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(crate) fn check(db: &Connection, principal: PrincipalId) -> Result<()> {
    let exhausted = db
        .prepare_cached(
            "SELECT 1 FROM claim_limits
         WHERE principal_id=?1 AND maximum <= (
            SELECT count(*) FROM operations o JOIN claims c USING (task_id)
            WHERE o.principal_id=?1 AND o.kind='create'
         )",
        )?
        .exists([principal.get()])?;
    if exhausted {
        return Err(StoreError::QuotaExceeded);
    }
    Ok(())
}
