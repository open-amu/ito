//! Supersession applies only to an abandoned managed preparation.
//! Independent windows and accepted receipts outlive process death.

use super::{Connection, Result, Scope, StoreError, WindowId, params};
use rusqlite::OptionalExtension;

pub(crate) enum Window {
    Independent,
    Add(Option<WindowId>),
}

// A new caller cannot possess the private window of an abandoned add.
// Only this window can be superseded. Its serial is never used again.
pub(super) fn pending_add(
    db: &Connection,
    scope: Scope,
    previous: Option<WindowId>,
) -> Result<Option<WindowId>> {
    let principal = scope.principal.get();
    let Some((serial, store_epoch)) = db.query_row(
        "SELECT window_id,store_epoch FROM request_windows WHERE principal_id=?1 AND pending_add=1",
        [principal], |row| Ok((row.get::<_,std::num::NonZeroU64>(0)?,row.get::<_,u64>(1)?))
    ).optional()? else {
        return Ok(None);
    };
    let current = WindowId {
        history: scope.history(),
        serial,
    };
    if scope.epoch.get() != store_epoch {
        return Err(StoreError::Corrupt);
    }
    if previous == Some(current) {
        return Ok(previous);
    }
    db.execute(
        "DELETE FROM identity_reservations WHERE principal_id=?1 AND window_id=?2
         AND request_id=?3 AND output_id=?3",
        params![
            principal,
            serial,
            current
                .request_id()
                .map_err(|_| StoreError::OutOfRange)?
                .get()
        ],
    )?;
    if db.execute(
        "DELETE FROM request_windows WHERE principal_id=?1 AND window_id=?2 AND pending_add=1",
        params![principal, serial],
    )? != 1
    {
        return Err(StoreError::Corrupt);
    }
    Ok(None)
}
