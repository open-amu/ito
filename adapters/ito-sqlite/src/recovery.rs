//! Block dispatch until an independent inventory accounts for every writer.

mod survey;

use rusqlite::{Connection, OptionalExtension};

use crate::{Result, StoreError};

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
