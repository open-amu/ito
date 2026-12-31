//! The receipt predates every dispatch even after the real binding arrives.
//! Never identify a queued request by a transient absence of a writer.

use super::read;
use crate::{Result, StoreError, sources::metainfo};
use ito_domain::{
    BindingId, ExecutionId, ManifestId, Selection, SelectionKey, SelectionVersion, Task,
};
use ito_ports::{
    acceptance::Receipt,
    sources::{ContentId, MetainfoStatus},
};
use rusqlite::{Connection, OptionalExtension};

pub(super) fn preceded_dispatch(
    db: &Connection,
    execution: ExecutionId,
    selection_version: u64,
) -> Result<bool> {
    Ok(db
        .prepare_cached(
            "SELECT 1 FROM selections s JOIN receipts r USING(operation_id)
         WHERE s.execution_id=?1 AND s.selection_version=?2 AND NOT EXISTS (
             SELECT 1 FROM attempts a WHERE a.execution_id=s.execution_id
               AND a.ordinal=1 AND (a.dispatch_control_version<r.control_version
                                   OR a.dispatch_revision<=r.revision))",
        )?
        .exists([execution.get(), selection_version])?)
}

// The dispatch already counted every earlier command. Subtract subsequent
// user choices, then check both sides of that boundary by indexed lookup.
pub(super) fn queued(db: &Connection, task: &Task, latest: u64, choices: u64) -> Result<u64> {
    let execution = task.execution().id;
    if task.last_attempt().is_none() {
        if choices != latest || !preceded_dispatch(db, execution, latest)? {
            return Err(StoreError::Corrupt);
        }
        return Ok(latest);
    }
    let prefix = latest.checked_sub(choices).ok_or(StoreError::Corrupt)?;
    if prefix < latest && preceded_dispatch(db, execution, prefix + 1)? {
        return Err(StoreError::Corrupt);
    }
    if prefix != 0 && preceded_dispatch(db, execution, prefix)? {
        return Ok(prefix);
    }
    if prefix != u64::from(task.latest_selection().is_some()) {
        return Err(StoreError::Corrupt);
    }
    Ok(0)
}

pub(crate) fn bind(db: &Connection, execution: ExecutionId, writer: BindingId) -> Result<()> {
    if db.execute(
        "UPDATE content_layouts SET binding_id=?2 WHERE execution_id=?1 AND binding_id IS NULL",
        [execution.get(), writer.get()],
    )? != 1
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(super) fn load(
    db: &Connection,
    execution: ExecutionId,
    selection_version: SelectionVersion,
) -> Result<Selection> {
    let (manifest, layout, count, released, operation) = db.query_row(
        "SELECT l.manifest_id,l.layout,s.member_count,(t.released OR NOT x.active),s.operation_id
         FROM content_layouts l JOIN selections s USING(execution_id,manifest_id)
         JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
         WHERE l.execution_id=?1 AND s.selection_version=?2",
        [execution.get(), selection_version.get()],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get::<_, Option<u64>>(4)?,
            ))
        },
    )?;
    let key = SelectionKey {
        manifest_id: ManifestId::new(manifest).ok_or(StoreError::Corrupt)?,
        selection_version,
    };
    Ok(read::group(db, execution, key, layout, count, released, operation)?.choice)
}

// A restart grant has no local rows until binding. An unsent retirement
// has none until dispatch or the first explicit choice. A local choice
// always takes precedence, including a replacement at version one.
pub(crate) fn effective(db: &Connection, task: &Task, key: SelectionKey) -> Result<Selection> {
    let owner = task.execution();
    let inherited = db
        .prepare_cached(
            "SELECT h.selection_execution,h.selection_version FROM execution_handoffs h
         JOIN executions x ON x.execution_id=h.selection_execution
         WHERE h.execution_id=?1 AND x.task_id=?2 AND x.active=0
           AND NOT EXISTS (SELECT 1 FROM selection_heads WHERE execution_id=?1)",
        )?
        .query_row([owner.id.get(), owner.task.get()], |row| {
            Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?))
        })
        .optional()?;
    let choice = if let Some((source, selected)) = inherited {
        let choice = load(
            db,
            ExecutionId::new(source).ok_or(StoreError::Corrupt)?,
            SelectionVersion::new(selected).ok_or(StoreError::Corrupt)?,
        )?;
        Selection::new(choice.manifest(), key.manifest_id, choice.files())
            .map_err(|_| StoreError::Corrupt)?
    } else {
        load(db, owner.id, key.selection_version)?
    };
    if choice.key() != key {
        return Err(StoreError::Corrupt);
    }
    Ok(choice)
}

// Until dispatch the only copy of this default is on the previous
// execution. Decode its exact membership even if the event was pruned.
pub(crate) fn validate_default(db: &Connection, owner: ExecutionId) -> Result<()> {
    let (source, selected) = default_source(db, owner)?;
    load(db, source, selected).map(drop)
}

pub(crate) fn default_source(
    db: &Connection,
    owner: ExecutionId,
) -> Result<(ExecutionId, SelectionVersion)> {
    let (source, selected) = db
        .prepare_cached(
            "SELECT selection_execution,selection_version FROM retirements WHERE execution_id=?1",
        )?
        .query_row([owner.get()], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok((
        ExecutionId::new(source).ok_or(StoreError::Corrupt)?,
        SelectionVersion::new(selected).ok_or(StoreError::Corrupt)?,
    ))
}

pub(super) fn validate(db: &Connection, task: &Task) -> Result<()> {
    let owner = task.execution();
    let latest = task.latest_selection().ok_or(StoreError::Corrupt)?;
    let choice = load(db, owner.id, latest.selection_version)?;
    if latest != choice.key() {
        return Err(StoreError::Corrupt);
    }
    if task.needs_full_recheck()
        && !preceded_dispatch(db, owner.id, latest.selection_version.get())?
    {
        // A transferred choice has no operation or new metainfo requirement.
        // Other retained payloads still belong to the predecessor's mapping.
        if db.prepare_cached(
            "SELECT 1 FROM execution_handoffs WHERE execution_id=?1 AND selection_execution IS NOT NULL",
        )?.exists([owner.id.get()])? {
            // load checked claims for a live group. Release keeps only the mapping.
            return crate::checkpoint::check_payload_mapping(db, owner.id);
        }
    }
    if !matches!(
        metainfo::status(db, owner.task)?,
        MetainfoStatus::Admitted(_) | MetainfoStatus::Supplied(_)
    ) || unexpected_payload(db, task)?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

fn unexpected_payload(db: &Connection, task: &Task) -> Result<bool> {
    let execution = task.execution().id;
    let query = if task.needs_full_recheck() {
        "SELECT 1 FROM payloads p JOIN retirements r USING(execution_id)
         WHERE p.execution_id=?1 AND p.file_id NOT IN
          (SELECT file_id FROM selection_members WHERE execution_id=?1)
           AND NOT EXISTS (SELECT 1 FROM payloads old WHERE old.execution_id=r.origin
                           AND old.file_id=p.file_id AND old.file_token=p.file_token)"
    } else {
        "SELECT 1 FROM payloads WHERE execution_id=?1 AND file_id NOT IN
         (SELECT file_id FROM selection_members WHERE execution_id=?1)"
    };
    Ok(db.prepare_cached(query)?.exists([execution.get()])?)
}

pub(super) fn replay(
    db: &Connection,
    receipt: Receipt,
    content: ContentId,
    choice: &Selection,
) -> Result<()> {
    let execution = db
        .query_row(
            "SELECT s.execution_id FROM selections s JOIN executions x USING(execution_id)
         WHERE s.operation_id=?1 AND x.task_id=?2 AND s.selection_version=?3",
            [
                receipt.operation.get(),
                receipt.task.get(),
                choice.selection_version().get(),
            ],
            |row| row.get::<_, u64>(0),
        )
        .optional()?
        .and_then(ExecutionId::new)
        .ok_or(StoreError::RequestConflict)?;
    if !preceded_dispatch(db, execution, choice.selection_version().get())?
        || metainfo::status(db, receipt.task)?
            .check_registration(Some(content))
            .is_err()
        || &load(db, execution, choice.selection_version())? != choice
    {
        return Err(StoreError::RequestConflict);
    }
    Ok(())
}
