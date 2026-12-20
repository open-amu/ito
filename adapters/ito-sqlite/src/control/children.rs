//! A stop is complete only for a sealed nonempty inventory. Never combine
//! partial lists or transfer closure facts across recycled native numbers.

use std::collections::{HashMap, HashSet};

use ito_ports::control::{Action, Child};
use rusqlite::{Connection, params};

use super::required;
use crate::{Result, StoreError};

/// Validate the entire report before writing any facts. A rejected manifest
/// may be recorded separately in the same transaction, with zero partial progress.
pub(super) fn matches(
    db: &Connection,
    action: Action,
    count: Option<usize>,
    children: &[Child],
) -> Result<bool> {
    if children.is_empty() || count.is_some_and(|expected| children.len() != expected) {
        return Ok(false);
    }
    let mut by_lifetime = HashMap::new();
    let mut handles = HashSet::new();
    for child in children {
        if i64::try_from(child.native.get()).is_err()
            || i64::try_from(child.lifetime.get()).is_err()
            || by_lifetime.insert(child.lifetime.get(), child).is_some()
            || !handles.insert(child.native)
        {
            return Ok(false);
        }
    }
    let mut statement = db.prepare_cached(
        "SELECT lifetime, native_id, stopped, closed, detached
         FROM control_children WHERE control_id=?1",
    )?;
    let mut rows = statement.query([action.id.get()])?;
    let mut seen = 0;
    while let Some(row) = rows.next()? {
        let Some(child) = by_lifetime.get(&row.get::<_, u64>(0)?) else {
            return Ok(false);
        };
        if child.native != row.get(1)?
            || (!child.stopped && row.get::<_, bool>(2)?)
            || (!child.closed && row.get::<_, bool>(3)?)
            || (!child.detached && row.get::<_, bool>(4)?)
        {
            return Ok(false);
        }
        seen += 1;
    }
    if seen != count.unwrap_or(0) {
        return Err(StoreError::Corrupt);
    }
    Ok(true)
}

pub(super) fn save(db: &Connection, action: Action, children: &[Child]) -> Result<bool> {
    let mut write = db.prepare_cached(
        "INSERT INTO control_children(control_id,lifetime,native_id,stopped,closed,detached)
         VALUES (?1,?2,?3,?4,?5,?6)
         ON CONFLICT(control_id,lifetime) DO UPDATE SET
             stopped=excluded.stopped,closed=excluded.closed,detached=excluded.detached
         WHERE native_id=excluded.native_id",
    )?;
    for child in children {
        required(write.execute(params![
            action.id.get(),
            child.lifetime.get(),
            child.native.get(),
            child.stopped,
            child.closed,
            child.detached
        ])?)?;
    }
    let drained = children.iter().all(|child| child.drained());
    if drained {
        let binding = action.binding;
        required(db.execute(
            "UPDATE bindings SET active=0 WHERE execution_id=?1 AND binding_id=?2 AND active=1",
            [binding.attempt.execution.id.get(), binding.id.get()],
        )?)?;
    }
    Ok(drained)
}
