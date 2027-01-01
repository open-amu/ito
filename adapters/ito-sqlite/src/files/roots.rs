//! The active manifest identifies the original root even after release.
//! Only outstanding claims bind the set of registrations at managed open.

use super::{FileIdentity, MAX_TARGETS, ManifestHeader, TaskId};
use crate::{StoreError, columns};
use rusqlite::{Connection, Row};

fn decode(row: &Row<'_>) -> crate::Result<ManifestHeader> {
    let root = super::manifest::token(columns::fixed(row, "root_token")?)?;
    let container = super::manifest::token(columns::fixed(row, "container_token")?)?;
    let target_count = row.get("file_count")?;
    if root == container || !(1..=MAX_TARGETS).contains(&target_count) {
        return Err(StoreError::Corrupt);
    }
    Ok(ManifestHeader { root, target_count })
}

pub(super) fn header(db: &Connection, task: TaskId) -> crate::Result<ManifestHeader> {
    let mut query = db.prepare_cached(
        "SELECT root_token,container_token,file_count
         FROM executions JOIN file_manifests USING(execution_id)
         WHERE task_id=?1 AND active=1",
    )?;
    let mut rows = query.query([task.get()])?;
    decode(rows.next()?.ok_or(StoreError::InvalidPlan)?)
}

fn claimed_root(row: &Row<'_>) -> crate::Result<FileIdentity> {
    if row.get::<_, i64>("active")? != 1 || row.get::<_, i64>("released")? != 0 {
        return Err(StoreError::Corrupt);
    }
    // A synthetic claim has no manifest and cannot be routed.
    if row.get::<_, Option<i64>>("execution_id")?.is_none() {
        return Err(StoreError::InvalidPlan);
    }
    Ok(decode(row)?.root)
}

pub(crate) fn check_claimed_roots(db: &Connection, roots: &[FileIdentity]) -> crate::Result<()> {
    // Earlier formats have no file_manifests. Only a profile without
    // claims can acquire its first registered root during this upgrade.
    if db.pragma_query_value(None, "user_version", |row| row.get::<_, i32>(0))? < 6 {
        if db.prepare("SELECT 1 FROM claims")?.exists([])? {
            return Err(StoreError::InvalidPlan);
        }
        return Ok(());
    }
    // Restore can archive a corrupt original. Defer row and count damage
    // until every readable claim has had a chance to veto replacement.
    let mut query = db.prepare(
        "SELECT x.active,t.released,m.execution_id,m.root_token,m.container_token,m.file_count
         FROM claims c
         LEFT JOIN executions x USING(execution_id,task_id)
         LEFT JOIN tasks t USING(task_id,output_id)
         LEFT JOIN file_manifests m USING(execution_id)",
    )?;
    let mut rows = query.query([])?;
    let mut damaged = false;
    while let Some(row) = rows.next()? {
        match claimed_root(row) {
            Ok(root) if !roots.contains(&root) => return Err(StoreError::Unauthorized),
            Ok(_) => {}
            Err(StoreError::Corrupt) => damaged = true,
            Err(error) => return Err(error),
        }
    }
    // Claims are unique by output. Equal totals also rule out silently
    // losing an entire claim without materializing a set of task IDs.
    if damaged
        || db.query_row(
            "SELECT (SELECT count(*) FROM claims) !=
                (SELECT count(*) FROM tasks WHERE released=0)",
            [],
            |row| row.get(0),
        )?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
