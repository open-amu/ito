//! Check the persisted window only after the receipt lookup missed.

use ito_ports::{acceptance::Request, clock::Clock};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Result, StoreError};

/// Single clock sample shared by admission and reservation expiry.
pub(super) struct Valid {
    pub(super) now: i64,
    pub(super) expires: i64,
}

pub(super) fn check(db: &Connection, clock: &dyn Clock, request: Request) -> Result<Valid> {
    let (issued, expires): (i64, i64) = db
        .query_row(
            "SELECT issued_at, expires_at FROM request_windows
             WHERE window_id=?1 AND principal_id=?2 AND store_epoch=?3",
            params![
                request.window.serial,
                request.scope.principal.get(),
                request.scope.epoch.get(),
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or(StoreError::RequestExpired)?;

    let now = i64::try_from(clock.now())?;
    if now == 0 {
        return Err(StoreError::Configuration);
    }
    // The host issued this window already. A backwards clock is transient:
    // refuse fresh work without discarding the key or extending its deadline.
    if now < issued {
        return Err(StoreError::ClockRegression);
    }
    if now >= expires {
        return Err(StoreError::RequestExpired);
    }
    Ok(Valid { now, expires })
}
