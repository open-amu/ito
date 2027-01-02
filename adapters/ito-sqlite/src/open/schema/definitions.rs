//! Compare the complete required DDL on every open. Only the definitions
//! compiled into this build can be shared across profiles.

use super::{CURRENT, catalog};
use crate::{Result, StoreError};
use rusqlite::{Connection, OptionalExtension};
use std::sync::OnceLock;

struct Definition {
    kind: String,
    name: String,
    sql: String,
}

fn reference(version: i32) -> Result<Vec<Definition>> {
    let db = catalog::reference(version)?;
    let mut expected = db.prepare(
        "SELECT type,name,sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'",
    )?;
    let mut rows = expected.query([])?;
    let mut definitions = Vec::new();
    while let Some(row) = rows.next()? {
        definitions.push(Definition {
            kind: row.get(0)?,
            name: row.get(1)?,
            sql: row.get::<_, String>(2)?.replace("\r\n", "\n"),
        });
    }
    Ok(definitions)
}

// Never cache a failed initialization, a user's database, a validation
// result or an older schema needed only during upgrade.
fn current() -> Result<&'static [Definition]> {
    static EXPECTED: OnceLock<Vec<Definition>> = OnceLock::new();
    if let Some(entries) = EXPECTED.get() {
        return Ok(entries);
    }
    let definitions = reference(CURRENT)?;
    Ok(EXPECTED.get_or_init(|| definitions))
}

pub(super) fn check(
    db: &Connection,
    version: i32,
    required: impl Fn(&str, &str) -> bool,
) -> Result<()> {
    let prior;
    let expected = if version == CURRENT {
        current()?
    } else {
        prior = reference(version)?;
        &prior
    };
    let mut query = db.prepare("SELECT sql FROM sqlite_schema WHERE type=?1 AND name=?2")?;
    for definition in expected {
        if !required(&definition.kind, &definition.name) {
            continue;
        }
        let sql: String = query
            .query_row([&definition.kind, &definition.name], |row| row.get(0))
            .optional()?
            .ok_or(StoreError::UnsupportedFormat)?;
        if sql.replace("\r\n", "\n") != definition.sql {
            return Err(StoreError::UnsupportedFormat);
        }
    }
    Ok(())
}

#[test]
fn current_receives_the_same_frozen_ddl_across_opens() -> Result<()> {
    let first = current()?;
    assert!(!first.is_empty());
    assert!(std::ptr::eq(first, current()?));
    Ok(())
}
