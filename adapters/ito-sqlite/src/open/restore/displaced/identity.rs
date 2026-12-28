//! A readable identity can veto replacement or raise the epoch floor.
//! It never authorizes opening a damaged database as an active store.

use super::schema;
use crate::{Result, StoreError};
use ito_ports::store::{ProfileId, StoreEpoch};
use rusqlite::{Connection, Row, types::ValueRef};

pub(super) fn read(db: &Connection, profile: ProfileId) -> Result<Option<StoreEpoch>> {
    let application: i32 = db.query_row("PRAGMA application_id", [], |row| row.get(0))?;
    if application == schema::BACKUP {
        return Err(StoreError::WrongEpoch);
    }
    let mut matching_profile = false;
    let mut highest = 0;
    if has_table(db, "store_meta")? {
        // A newer schema may still expose either identifier independently.
        let mut metadata = db.prepare("SELECT * FROM main.store_meta")?;
        let mut rows = metadata.query([])?;
        while let Some(row) = rows.next()? {
            if let Some(owner) = positive(row, "profile_id")? {
                if owner != profile.get() {
                    return Err(StoreError::WrongProfile);
                }
                matching_profile = true;
            }
            if let Some(value) = positive(row, "store_epoch")? {
                highest = highest.max(value);
            }
        }
    }
    // A damaged header can lose the application marker while the table
    // still identifies this profile. An epoch alone proves no ownership.
    if application != schema::ACTIVE && !matching_profile {
        let pages: u64 = db.query_row("PRAGMA page_count", [], |row| row.get(0))?;
        if pages != 0 {
            return Err(StoreError::UnsupportedFormat);
        }
    }
    if highest >= i32::MAX as u64 {
        // An unreadable corroborating page cannot erase a ceiling we
        // already saw in the metadata. Preserve operational errors.
        match recorded_epoch(db) {
            Ok(Some(recorded)) => highest = recorded,
            Ok(None) => {}
            Err(StoreError::Database(error)) if super::unreadable(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(StoreEpoch::new(highest))
}

fn has_table(db: &Connection, name: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1 COLLATE NOCASE")?
        .exists([name])?)
}

// A damaged singleton can claim the very last partition. Check the
// recorded history and allocator before allowing use of a lower one.
// A confirmed maximum or one with no contrary evidence stays exhausted.
fn recorded_epoch(db: &Connection) -> Result<Option<u64>> {
    let mut highest = None;
    for (table, query) in [
        ("store_epochs", "SELECT * FROM main.store_epochs"),
        ("identity_sequence", "SELECT * FROM main.identity_sequence"),
    ] {
        if !has_table(db, table)? {
            continue;
        }
        let mut statement = db.prepare(query)?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            highest = highest.max(positive(row, "store_epoch")?);
        }
    }
    Ok(highest)
}

fn positive(row: &Row<'_>, name: &str) -> Result<Option<u64>> {
    let Ok(column) = row.as_ref().column_index(name) else {
        return Ok(None);
    };
    Ok(match row.get_ref(column)? {
        ValueRef::Integer(value) if value > 0 => Some(value as u64),
        _ => None,
    })
}
