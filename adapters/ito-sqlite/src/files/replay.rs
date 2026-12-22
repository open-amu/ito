//! Replay compares the original request fields without constructing a
//! potentially much larger stored manifest or granting access to its files.

use super::manifest;
use crate::{Result, StoreError};
use ito_domain::{ExecutionId, TaskId};
use ito_ports::files::{FileIdentity, MAX_TARGETS, Target};
use rusqlite::{Connection, types::ValueRef};

pub(crate) fn check_replay<'a>(
    db: &Connection,
    task: TaskId,
    root: Option<FileIdentity>,
    targets: impl ExactSizeIterator<Item = &'a Target>,
) -> Result<()> {
    let mut query = db.prepare_cached(
        "SELECT x.execution_id,f.root_token,f.file_count FROM executions x
         LEFT JOIN file_manifests f USING(execution_id)
         WHERE x.task_id=?1 AND x.active=1",
    )?;
    let mut rows = query.query([task.get()])?;
    let row = rows.next()?.ok_or(StoreError::Corrupt)?;
    let execution = ExecutionId::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
    let bytes = match row.get_ref(1)? {
        ValueRef::Null if root.is_none() && targets.len() == 0 => return Ok(()),
        ValueRef::Null => return Err(StoreError::RequestConflict),
        ValueRef::Blob(bytes) => bytes,
        _ => return Err(StoreError::Corrupt),
    };
    let stored = manifest::token(bytes.try_into().map_err(|_| StoreError::Corrupt)?)?;
    let count: usize = row.get(2)?;
    if !(1..=MAX_TARGETS).contains(&count) {
        return Err(StoreError::Corrupt);
    }
    if root != Some(stored) || count != targets.len() {
        return Err(StoreError::RequestConflict);
    }
    compare(db, execution, targets)
}

fn compare<'a>(
    db: &Connection,
    execution: ExecutionId,
    targets: impl Iterator<Item = &'a Target>,
) -> Result<()> {
    let mut query = db.prepare_cached(
        "SELECT ordinal,path,kind FROM artifacts WHERE execution_id=?1 ORDER BY ordinal",
    )?;
    let mut rows = query.query([execution.get()])?;
    for (ordinal, target) in targets.enumerate() {
        let row = rows.next()?.ok_or(StoreError::Corrupt)?;
        if row.get::<_, usize>(0)? != ordinal {
            return Err(StoreError::Corrupt);
        }
        let path = row.get_ref(1)?.as_str().map_err(|_| StoreError::Corrupt)?;
        let role = row.get_ref(2)?.as_str().map_err(|_| StoreError::Corrupt)?;
        if path != target.path || manifest::decode(role)? != target.kind {
            return Err(StoreError::RequestConflict);
        }
    }
    if rows.next()?.is_some() {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
