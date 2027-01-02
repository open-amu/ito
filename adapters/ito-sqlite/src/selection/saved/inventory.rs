//! A listing spans every retained claim, not just the current picker.
//! Validate in slot order without collecting paths during open or release.

use super::{folder, payload};
use crate::{Result, StoreError, files, selection};
use ito_domain::{ExecutionId, Task, TaskId};
use ito_ports::files::{Manifest, Payload};
use rusqlite::{Connection, OptionalExtension};

pub(crate) fn visit(
    db: &Connection,
    owner: ExecutionId,
    mut accept: impl FnMut(Payload) -> Result<()>,
) -> Result<Option<String>> {
    let count = db
        .prepare_cached(
            "SELECT n.file_count FROM executions x JOIN task_titles n USING(task_id)
         WHERE x.execution_id=?1",
        )?
        .query_row([owner.get()], |row| row.get::<_, usize>(0))
        .optional()?
        .ok_or(StoreError::Corrupt)?;
    if count == 0 {
        return Err(StoreError::Corrupt);
    }
    let mut directory: Option<String> = None;
    let mut left = count;
    crate::member_pages::scan(
        db,
        "SELECT * FROM payload_locations WHERE execution_id=?1 AND file_id>?2 ORDER BY file_id LIMIT ?3",
        &[owner.get()],
        |row| {
            left = left.checked_sub(1).ok_or(StoreError::Corrupt)?;
            let item = payload(row)?;
            let saved = item.saved.as_ref().ok_or(StoreError::Corrupt)?;
            let top = folder(&saved.path);
            if left == count - 1 {
                directory = top.map(str::to_owned);
            } else if directory.as_deref() != top {
                return Err(StoreError::Corrupt);
            }
            let id = item.file_id.get().to_be_bytes();
            accept(item)?;
            Ok(id)
        },
    )?;
    Ok(directory)
}

pub(crate) fn locations(db: &Connection, task: &Task) -> Result<Option<(Manifest, Vec<Payload>)>> {
    let owner = task.execution().id;
    let mut items = Vec::new();
    visit(db, owner, |item| {
        items.push(item);
        Ok(())
    })?;
    if items.is_empty() {
        return Ok(None);
    }
    selection::check_claims(db, owner)?;
    let base = files::load(db, owner)?.ok_or(StoreError::Corrupt)?;
    files::check_count(db, owner, base.artifacts.len())?;
    Ok(Some((base, items)))
}

pub(crate) fn validate(db: &Connection) -> Result<()> {
    // The other direction matters too. A surviving path cannot create
    // a reservation for an unallocated slot or a released task.
    if db
        .prepare(
            "SELECT 1 FROM saved_files s WHERE NOT EXISTS (
            SELECT 1 FROM task_file_names n JOIN tasks t USING(task_id)
             JOIN executions x USING(task_id) JOIN file_manifests f USING(execution_id)
             JOIN payloads p USING(execution_id)
             WHERE n.task_id=s.task_id AND n.file_id=s.file_id AND t.released=0 AND x.active=1
               AND (instr(s.path,'/')>0)=(s.parent_token!=f.root_token)
               AND (s.inode IS NOT NULL OR (s.file_token=s.object_token AND n.bytes>0))
               AND p.file_token=s.file_token AND hex(p.file_id)=printf('%016X',s.file_id))",
        )?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    let mut query = db.prepare(
        "SELECT x.execution_id FROM task_titles n JOIN tasks t USING(task_id)
         JOIN executions x USING(task_id) WHERE x.active=1 AND t.released=0",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let owner = ExecutionId::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
        visit(db, owner, |_| Ok(()))?;
    }
    Ok(())
}

// A blocked delete or an incomplete mapping must also roll back release.
pub(crate) fn retire(db: &Connection, task: TaskId) -> Result<()> {
    let expected: usize = db
        .prepare_cached(
            "SELECT count(*) FROM executions x JOIN payloads p USING(execution_id)
         JOIN task_titles n USING(task_id) WHERE x.active=1 AND x.task_id=?1",
        )?
        .query_row([task.get()], |row| row.get(0))?;
    if db.execute("DELETE FROM saved_files WHERE task_id=?1", [task.get()])? != expected {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
