//! Restart owns the profile lock. No delivery from a previous host can be
//! treated as unsent, including one interrupted before calling the driver.

mod survey;

use rusqlite::{Connection, OptionalExtension};

use crate::{Result, StoreError, lifecycle, projection};

pub(crate) fn can_dispatch(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT verified FROM recovery_barrier JOIN store_meta USING(store_epoch)
         WHERE recovery_barrier.singleton=1",
        [],
        |row| row.get(0),
    )
    .optional()?
    .ok_or(StoreError::Corrupt)
}

pub(crate) fn restart(db: &Connection) -> Result<()> {
    can_dispatch(db)?;
    projection::recover_inventory(db)?;
    lifecycle::recover(db)
}
