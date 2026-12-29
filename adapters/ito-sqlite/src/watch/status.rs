//! Neither a live writer nor a prior command grants visibility. Check
//! each active execution and revision before coalescing its observations.

use crate::{Result, StoreError};
use ito_ports::{
    acceptance::Scope,
    watch::{Filter, STATUS_ROWS, StatusKey},
};
use rusqlite::{Connection, params_from_iter};

pub(super) fn visible_statuses(
    db: &Connection,
    scope: Scope,
    filter: Filter,
    keys: &[StatusKey],
) -> Result<Vec<StatusKey>> {
    if keys.len() > STATUS_ROWS {
        return Err(StoreError::QuotaExceeded);
    }
    let Some((_, rest)) = keys.split_first() else {
        return Ok(Vec::new());
    };
    // Only the number of placeholders varies. Ownership is checked even
    // when the subscription filter identifies exactly one task.
    let extra = ",(?,?,?,?,?)".repeat(rest.len());
    let mut query = db.prepare_cached(&format!(
        "WITH requested(position,task_id,execution_id,control_version,revision)
         AS (VALUES (?,?,?,?,?){extra})
         SELECT max(r.position) AS latest FROM requested r
         JOIN tasks t ON t.task_id=r.task_id AND t.control_version=r.control_version
            AND t.revision=r.revision
         JOIN executions x ON x.execution_id=r.execution_id AND x.task_id=t.task_id
         WHERE t.released=0 AND x.active=1 AND EXISTS (
             SELECT 1 FROM operations o WHERE o.kind='create'
               AND o.task_id=t.task_id AND o.principal_id=?)
         GROUP BY r.task_id ORDER BY latest"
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
    let mut rows = query.query(params_from_iter(requested.chain([scope.principal.get()])))?;
    let mut visible = Vec::new();
    while let Some(row) = rows.next()? {
        let key = keys
            .get(row.get::<_, usize>(0)?)
            .ok_or(StoreError::Corrupt)?;
        if filter.includes(key.task) {
            visible.push(*key);
        }
    }
    Ok(visible)
}

#[cfg(test)]
mod tests;
