//! Replay, validation and upgrade must split the same ordered catalog.
//! The installed prefix is never applied again to the user's database.

use super::{CURRENT, Migration, OpenMode, split};
use crate::Result;
use rusqlite::{Connection, Transaction};

impl Migration {
    fn apply_sql(&self, db: &Connection) -> Result<()> {
        for script in self.scripts {
            db.execute_batch(script)?;
        }
        Ok(())
    }
}

pub(in crate::open::schema) fn reference(schema_version: i32) -> Result<Connection> {
    let (installed, _) = split(schema_version);
    let db = Connection::open_in_memory()?;
    for step in installed {
        step.apply_sql(&db)?;
    }
    Ok(db)
}

pub(in crate::open::schema) fn validate(db: &Connection, schema_version: i32) -> Result<()> {
    let (installed, pending) = split(schema_version);
    for step in installed {
        if let Some(check) = step.validate {
            check(db)?;
        }
    }
    if let Some(check) = pending.first().and_then(|next| next.before) {
        check(db)?;
    }
    Ok(())
}

pub(in crate::open::schema) fn upgrade(
    db: &Transaction<'_>,
    mode: OpenMode,
    schema_version: i32,
) -> Result<()> {
    let (_, pending) = split(schema_version);
    for step in pending {
        if let Some(check) = step.before {
            check(db)?;
        }
        step.apply_sql(db)?;
        if let Some(initialize) = step.after {
            initialize(db, mode)?;
        }
    }
    if !pending.is_empty() {
        db.pragma_update(None, "user_version", CURRENT)?;
    }
    Ok(())
}
