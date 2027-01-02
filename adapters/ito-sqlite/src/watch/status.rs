//! Neither a live writer nor a prior command grants visibility. Check
//! each active execution and revision before coalescing its observations.

use super::read::{HEADS, head};
use crate::{Result, StoreError};
use ito_ports::{
    acceptance::Scope,
    watch::{Filter, STATUS_ROWS, StatusKey, VisibleStatus},
};
use rusqlite::{Connection, params_from_iter};

pub(super) fn visible_statuses(
    db: &Connection,
    scope: Scope,
    filter: Filter,
    keys: &[StatusKey],
    bounds: (u64, u64),
) -> Result<Vec<VisibleStatus>> {
    if keys.len() > STATUS_ROWS {
        return Err(StoreError::QuotaExceeded);
    }
    let Some((_, rest)) = keys.split_first() else {
        return Ok(Vec::new());
    };
    // Resolve only the bounded set of matching observations against the
    // same authorized heads as a snapshot. No separate read per sample.
    let extra = ",(?,?,?,?,?)".repeat(rest.len());
    let mut query = db.prepare_cached(&format!(
        "WITH heads AS ({HEADS}),
         requested(position,task_id,execution_id,control_version,revision)
         AS (VALUES (?,?,?,?,?){extra}),
         matching AS (
             SELECT r.task_id,max(r.position) AS latest FROM requested r
             JOIN tasks t ON t.task_id=r.task_id AND t.control_version=r.control_version
                AND t.revision=r.revision
             JOIN executions x ON x.execution_id=r.execution_id AND x.task_id=t.task_id
             WHERE t.released=0 AND x.active=1 GROUP BY r.task_id
         )
         SELECT m.latest,h.* FROM matching m CROSS JOIN heads h
         WHERE h.owner=m.task_id ORDER BY m.latest"
    ))?;
    let requested = (0_u64..).zip(keys).flat_map(|(position, key)| {
        [
            position,
            key.task.get(),
            key.execution.get(),
            key.control_version.get(),
            key.revision.get(),
        ]
    });
    let mut rows = query.query(params_from_iter(
        [scope.principal.get()].into_iter().chain(requested),
    ))?;
    let mut visible = Vec::new();
    while let Some(row) = rows.next()? {
        let &key = keys
            .get(row.get::<_, usize>(0)?)
            .ok_or(StoreError::Corrupt)?;
        if filter.includes(key.task) {
            let record = head(db, row, key.task, bounds)?;
            if record.task != key.task
                || record.revision != key.revision
                || record.control_version != key.control_version
                || record.released
            {
                return Err(StoreError::Corrupt);
            }
            visible.push(VisibleStatus { key, record });
        }
    }
    Ok(visible)
}

#[cfg(test)]
mod tests;
