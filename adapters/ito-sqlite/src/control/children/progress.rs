//! Derive inspection progress from durable slots, never from a worker's
//! last request. A replay or a changed page size cannot skip a missing child.

use std::num::NonZeroU64;

use rusqlite::Connection;

use crate::{Result, StoreError};

pub(super) enum Outstanding {
    Missing(usize),
    Live(usize),
    Drained,
}

pub(super) fn outstanding(
    db: &Connection,
    control_id: NonZeroU64,
    total: usize,
) -> Result<Outstanding> {
    let (count, first, last) = db
        .prepare_cached(
            "SELECT count(*), min(slot), max(slot) FROM control_children WHERE control_id=?1",
        )?
        .query_row([control_id], |row| {
            Ok((
                row.get::<_, usize>(0)?,
                row.get::<_, Option<usize>>(1)?,
                row.get::<_, Option<usize>>(2)?,
            ))
        })?;
    if total == 0 || count > total || last.is_some_and(|slot| slot >= total) {
        return Err(StoreError::Corrupt);
    }
    if count == total {
        // Unique slots in [0,total) now cover every lifetime exactly once.
        let live = db
            .prepare_cached(
                "SELECT min(slot) FROM control_children WHERE control_id=?1
                   AND (stopped=0 OR closed=0 OR detached=0)",
            )?
            .query_row([control_id], |row| row.get::<_, Option<usize>>(0))?;
        return Ok(live.map_or(Outstanding::Drained, Outstanding::Live));
    }
    if first != Some(0) {
        return Ok(Outstanding::Missing(0));
    }
    if last == count.checked_sub(1) {
        return Ok(Outstanding::Missing(count));
    }
    // Only an out-of-order arrival requires seeking a hole in the prefix.
    let missing = db
        .prepare_cached(
            "SELECT a.slot+1 FROM control_children a
             WHERE a.control_id=?1 AND NOT EXISTS (
                 SELECT 1 FROM control_children b WHERE b.control_id=?1 AND b.slot=a.slot+1)
             ORDER BY a.slot LIMIT 1",
        )?
        .query_row([control_id], |row| row.get(0))?;
    Ok(Outstanding::Missing(missing))
}
