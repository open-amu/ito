//! Output claims and pending identities have different lifetimes and budgets.

#[cfg(test)]
mod tests;

use ito_ports::acceptance::PrincipalId;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Result, SqliteStore, StoreError};

// Enough for a full writer queue of independent creates by one principal.
const DEFAULT_RESERVATION_LIMIT: u32 = 64;

impl SqliteStore {
    /// Limit held outputs, including tasks still draining after removal.
    /// None removes the limit. Lowering it never evicts a writer.
    /// A new principal starts inactive. Changing a limit never grants access.
    pub fn set_claim_limit(&self, principal: PrincipalId, maximum: Option<u32>) -> Result<()> {
        self.writer
            .transact(move |db| Limit::Claims.set(db, principal, maximum))
    }

    /// Limit live, unconsumed identity reservations across all of a principal's
    /// windows. None restores the default of 64. Lowering the limit preserves
    /// existing reservations, including those awaiting a retry after rollback.
    pub fn set_reservation_limit(
        &self,
        principal: PrincipalId,
        maximum: Option<u32>,
    ) -> Result<()> {
        self.writer
            .transact(move |db| Limit::Reservations.set(db, principal, maximum))
    }
}

enum Limit {
    Claims,
    Reservations,
}

impl Limit {
    fn set(self, db: &Connection, principal: PrincipalId, maximum: Option<u32>) -> Result<()> {
        let principal = i64::try_from(principal.get())?;
        match self {
            Self::Reservations => Self::save(db, "reservation_limits", principal, maximum),
            Self::Claims => {
                let grant = || {
                    db.query_row(
                        "SELECT authorization,active FROM principals WHERE principal_id=?1",
                        [principal],
                        |row| Ok((row.get::<_, u64>(0)?, row.get::<_, i64>(1)?)),
                    )
                    .optional()
                };
                let mut expected = grant()?;
                if expected.is_none() && maximum.is_some() {
                    if db.execute(
                        "INSERT INTO principals(principal_id,authorization,active) VALUES (?1,1,0)",
                        [principal],
                    )? != 1
                    {
                        return Err(StoreError::Corrupt);
                    }
                    expected = Some((1, 0));
                }
                Self::save(db, "claim_limits", principal, maximum)?;
                if grant()? != expected {
                    return Err(StoreError::Corrupt);
                }
                Ok(())
            }
        }
    }

    fn save(db: &Connection, table: &str, principal: i64, maximum: Option<u32>) -> Result<()> {
        if let Some(limit) = maximum {
            let changed = db.execute(
                &format!(
                    "INSERT INTO {table}(principal_id, maximum) VALUES (?1,?2)
                     ON CONFLICT(principal_id) DO UPDATE SET maximum=excluded.maximum"
                ),
                params![principal, limit],
            )?;
            if changed != 1 {
                return Err(StoreError::Corrupt);
            }
        } else {
            db.execute(
                &format!("DELETE FROM {table} WHERE principal_id=?1"),
                [principal],
            )?;
        }
        let actual = db
            .query_row(
                &format!("SELECT maximum FROM {table} WHERE principal_id=?1"),
                [principal],
                |row| row.get::<_, u32>(0),
            )
            .optional()?;
        if actual != maximum {
            return Err(StoreError::Corrupt);
        }
        Ok(())
    }
}

// Recheck the durable output quota even when committing a prepared plan.
pub(crate) fn check_claim(db: &Connection, principal: PrincipalId) -> Result<()> {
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

// Only new reservations consume a slot. Check in the allocating transaction
// after looking up the exact request, before advancing the epoch's sequence.
pub(crate) fn check_reservation(db: &Connection, principal: PrincipalId, now: i64) -> Result<()> {
    let exhausted: bool = db
        .prepare_cached(
            "SELECT count(*) >= coalesce(
                 (SELECT maximum FROM reservation_limits WHERE principal_id=?1), ?3)
             FROM identity_reservations WHERE principal_id=?1 AND expires_at>?2",
        )?
        .query_row(
            params![principal.get(), now, DEFAULT_RESERVATION_LIMIT],
            |row| row.get(0),
        )?;
    if exhausted {
        return Err(StoreError::QuotaExceeded);
    }
    Ok(())
}
