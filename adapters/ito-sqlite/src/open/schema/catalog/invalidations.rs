//! An invalidation must sit between a retirement with coverage and the first
//! dispatch. A pruned event cannot restore coverage in a later successor.

use crate::{Result, StoreError, columns, selection};
use ito_domain::{FileId, ManifestId};
use rusqlite::Connection;

pub(super) fn validate(db: &Connection) -> Result<()> {
    // The first repair seal collects its predecessor's bitmap. The
    // retirement keeps its source identity after that slot is gone.
    for query in [
        "SELECT 1 FROM completion_invalidations i JOIN retirements r USING(execution_id)
          JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
          JOIN event_cursor w ON w.singleton=1 LEFT JOIN events e ON e.seq=i.event_seq
          LEFT JOIN events p ON p.seq=r.event_seq
          LEFT JOIN task_metainfo m ON m.task_id=x.task_id
          LEFT JOIN checkpoints k ON k.execution_id=r.meter_execution AND k.serial=r.meter_serial
         WHERE i.revision<=r.revision OR i.revision>t.revision
           OR i.event_seq<=r.event_seq OR i.event_seq>w.high_water
           OR i.piece_index NOT BETWEEN 0 AND 2097151
           OR (k.piece_count IS NOT NULL AND i.piece_index>=k.piece_count)
           OR r.selection_execution IS NULL OR r.meter_execution IS NULL
           OR m.origin IS NULL OR m.origin NOT IN ('admitted','supplied')
           OR (p.seq IS NOT NULL AND (p.completion IS NULL
               OR p.completion NOT IN ('incomplete','wanted_only','all_verified')))
           OR EXISTS (SELECT 1 FROM attempts a WHERE a.execution_id=i.execution_id
                       AND a.dispatch_revision<=i.revision)
           OR (i.event_seq>w.retained_after AND (
               e.task_id IS NOT x.task_id OR e.revision IS NOT i.revision
               OR e.kind IS NOT 'checkpoint' OR e.creation IS NOT 'ready'
               OR e.control_version<r.control_version OR e.control_version>t.control_version
               OR e.frozen!=0 OR e.released!=0 OR e.latest_selection_version IS NOT 1
               OR e.selection_status IS NOT 'pending' OR e.selection_version IS NOT 1
               OR e.manifest_id IS NOT r.manifest_id OR e.completion IS NOT NULL
               OR e.desired='removed'))",
        "SELECT 1 FROM events e WHERE e.kind='checkpoint' AND e.creation='ready'
          AND NOT EXISTS (SELECT 1 FROM completion_invalidations i WHERE i.event_seq=e.seq)",
        "SELECT 1 FROM completion_invalidations i JOIN executions bad USING(execution_id)
          JOIN tasks t USING(task_id) JOIN executions x ON x.task_id=t.task_id AND x.active=1
          LEFT JOIN retirements r ON r.execution_id=x.execution_id
          LEFT JOIN restarts s ON s.execution_id=x.execution_id
          JOIN executions source ON source.execution_id=coalesce(r.meter_execution,s.checkpoint_execution)
         WHERE t.completion IS NOT NULL AND t.checkpoint_serial IS NULL
          AND source.generation<bad.generation",
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    check_retained(db)
}

// The retirement identifies its own immutable selection. While its seal
// survives, the reported piece must intersect a complete, nonempty
// member. A set bit alone might belong only to an unfinished neighbour.
fn check_retained(db: &Connection) -> Result<()> {
    let mut statement = db.prepare(
        "SELECT r.selection_execution,r.selection_version,i.piece_index,r.manifest_id,
                l.layout,k.verified,k.piece_count
           FROM completion_invalidations i JOIN retirements r USING(execution_id)
           JOIN checkpoints k ON k.execution_id=r.meter_execution AND k.serial=r.meter_serial
           LEFT JOIN content_layouts l ON l.execution_id=r.selection_execution AND l.manifest_id=r.manifest_id",
    )?;
    let mut members = db.prepare(
        "SELECT file_id FROM selection_members WHERE execution_id=?1 AND selection_version=?2",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id = ManifestId::new(row.get("manifest_id")?).ok_or(StoreError::Corrupt)?;
        let layout = selection::decode_layout(id, columns::bytes(row, "layout")?)?;
        let piece: u64 = row.get("piece_index")?;
        let bits = columns::bytes(row, "verified")?;
        if row.get::<_, u64>("piece_count")? != layout.piece_count() {
            return Err(StoreError::Corrupt);
        }
        let mut selected = members.query([
            row.get::<_, u64>("selection_execution")?,
            row.get::<_, u64>("selection_version")?,
        ])?;
        let mut covered = false;
        while let Some(member) = selected.next()? {
            let raw = columns::fixed(member, "file_id")?;
            let file = FileId::new(u64::from_be_bytes(raw)).ok_or(StoreError::Corrupt)?;
            let span = layout.file(file).map_err(|_| StoreError::Corrupt)?;
            let width = span.piece_length();
            let end = span.offset() + span.length();
            let mut range = span.offset() / width..end.div_ceil(width);
            if span.length() != 0
                && range.contains(&piece)
                && range.all(|i| {
                    bits.get((i / 8) as usize)
                        .is_some_and(|byte| byte & (1 << (i % 8)) != 0)
                })
            {
                covered = true;
                break;
            }
        }
        if !covered {
            return Err(StoreError::Corrupt);
        }
    }
    Ok(())
}
