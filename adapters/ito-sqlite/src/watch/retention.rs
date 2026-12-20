//! Delete only a contiguous prefix. Clock corrections must never create holes.

use ito_ports::watch::{EVENT_BYTES, Pruned, Retention, SCAN_ROWS};
use rusqlite::Connection;

use super::read;
use crate::{Result, StoreError};

pub(super) fn prune(db: &Connection, retention: Retention, now: u64) -> Result<Pruned> {
    let (previous, high_water) = read::bounds(db)?;
    let size_cutoff = high_water.saturating_sub(retention.bytes / EVENT_BYTES);
    let deadline = now.saturating_sub(retention.seconds);
    let mut query =
        db.prepare_cached("SELECT seq,recorded_at FROM events ORDER BY seq LIMIT ?1 + 1")?;
    let mut rows = query.query([SCAN_ROWS])?;
    let mut retained_after = previous;
    let mut count = 0_usize;
    let mut more = false;
    while let Some(row) = rows.next()? {
        let sequence: u64 = row.get(0)?;
        let recorded_at: u64 = row.get(1)?;
        // Pre-watch history can contain disconnected rows before the
        // retained suffix. Reclaim those within the same bounded pass.
        if sequence > previous {
            if retained_after.checked_add(1) != Some(sequence) || sequence > high_water {
                return Err(StoreError::Corrupt);
            }
            if sequence > size_cutoff && (recorded_at == 0 || recorded_at > deadline) {
                break;
            }
        }
        if count == usize::from(SCAN_ROWS) {
            more = true;
            break;
        }
        retained_after = retained_after.max(sequence);
        count = count.checked_add(1).ok_or(StoreError::OutOfRange)?;
    }
    drop(rows);
    if count > 0 {
        let deleted = db.execute(
            "DELETE FROM events WHERE seq IN (SELECT seq FROM events ORDER BY seq LIMIT ?1)",
            [i64::try_from(count)?],
        )?;
        if deleted != count || read::bounds(db)? != (retained_after, high_water) {
            return Err(StoreError::Corrupt);
        }
    }
    Ok(Pruned {
        retained_after,
        more,
    })
}

/// Only the retained suffix must be contiguous. Older task heads and
/// receipts can legitimately refer to sequences that no longer exist.
pub(crate) fn validate_log(db: &Connection) -> Result<()> {
    let valid = db
        .prepare(
            "SELECT 1 FROM event_cursor WHERE singleton=1
            AND high_water>=coalesce((SELECT max(updated_seq) FROM tasks),0)
            AND high_water>=coalesce((SELECT max(seq) FROM events),0)
            AND high_water-retained_after=(SELECT count(*) FROM events WHERE seq>retained_after)",
        )?
        .exists([])?;
    if !valid {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
