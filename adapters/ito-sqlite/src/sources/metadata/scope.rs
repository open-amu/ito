//! Replays may name a retired writer. Fresh metadata needs the exact live
//! binding, current claim and independently verified managed directory.

use super::super::read;
use crate::{Result, StoreError, authority, files, projection, recovery, selection};
use ito_domain::{Desired, FileManifest, ManifestId, TaskId};
use ito_ports::{
    acceptance::Scope,
    files::FileIdentity,
    sources::{MetadataAdmission, MetadataInput},
};
use rusqlite::{Connection, OptionalExtension, params};

pub(crate) fn check_layout(db: &Connection, task: TaskId, manifest: &FileManifest) -> Result<()> {
    let mut stmt =
        db.prepare_cached("SELECT manifest_id,layout FROM metadata_source_sets WHERE task_id=?1")?;
    let mut rows = stmt.query([task.get()])?;
    if let Some(row) = rows.next()?
        && (row.get::<_, u64>(0)? != manifest.manifest_id().get()
            || row.get_ref(1)?.as_blob().ok()
                != Some(selection::encode_layout(manifest).as_slice()))
    {
        return Err(StoreError::StalePlan);
    }
    Ok(())
}

pub(in crate::sources) fn validate(db: &Connection) -> Result<()> {
    let mut stmt =
        db.prepare("SELECT complete,manifest_id,layout FROM metadata_source_inventory")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if !row.get::<_, bool>(0)? {
            return Err(StoreError::Corrupt);
        }
        let id = ManifestId::new(row.get(1)?).ok_or(StoreError::Corrupt)?;
        let bytes = row.get_ref(2)?.as_blob().map_err(|_| StoreError::Corrupt)?;
        selection::decode_layout(id, bytes)?;
    }
    Ok(())
}

fn managed(
    db: &Connection,
    scope: Scope,
    root: FileIdentity,
    input: &MetadataInput,
) -> Result<usize> {
    authority::check(db, scope)?;
    let owner = input.owner(scope.profile);
    if !authority::owns(db, scope, owner.task)? {
        return Err(StoreError::Unauthorized);
    }
    let binding = input.binding();
    let execution = binding.attempt.execution;
    let row = db
        .query_row(
            "SELECT f.file_count,f.root_token FROM tasks t JOIN executions x USING(task_id)
         JOIN bindings b USING(execution_id) JOIN file_manifests f USING(execution_id)
         WHERE t.task_id=?1 AND t.source_id=?2 AND x.execution_id=?3 AND x.generation=?4
           AND x.instance_id=?5 AND x.instance_epoch=?6 AND b.binding_id=?7 AND b.attempt=?8",
            params![
                owner.task.get(),
                owner.source.get(),
                execution.id.get(),
                execution.generation.get(),
                execution.session.instance.get(),
                execution.session.epoch.get(),
                binding.id.get(),
                binding.attempt.number.get(),
            ],
            |r| Ok((r.get::<_, usize>(0)?, r.get::<_, [u8; 16]>(1)?)),
        )
        .optional()?
        .ok_or(StoreError::UnmatchedBinding)?;
    if row.1 != root.get().to_be_bytes() {
        return Err(StoreError::Unauthorized);
    }
    Ok(row.0)
}

pub(super) fn prepare(
    db: &Connection,
    scope: Scope,
    root: FileIdentity,
    input: &MetadataInput,
) -> Result<MetadataAdmission> {
    let count = managed(db, scope, root, input)?;
    let binding = input.binding();
    let owner = binding.attempt.execution;
    let manifest = input.manifest();
    if read::has_metadata(db, owner.task)? {
        check_layout(db, owner.task, manifest)?;
        return Ok(MetadataAdmission::Replay);
    }
    let task = projection::task(db, owner.task)?.ok_or(StoreError::Corrupt)?;
    if task.execution() != owner || !task.writers().contains(binding) {
        return Err(StoreError::UnmatchedBinding);
    }
    if task.desired() == Desired::Removed {
        return Err(StoreError::StalePlan);
    }
    if task.is_frozen() || !recovery::can_dispatch(db)? {
        return Err(StoreError::RecoveryRequired);
    }
    files::check_count(db, owner.id, count)?;
    if task.latest_selection().is_some() && !db.prepare_cached(
        "SELECT 1 FROM content_layouts WHERE execution_id=?1 AND manifest_id=?2 AND layout=?3"
    )?.exists(params![owner.id.get(), manifest.manifest_id().get(), selection::encode_layout(manifest)])? {
        return Err(StoreError::StalePlan);
    }
    Ok(MetadataAdmission::Fresh(Box::new(task)))
}
