//! Rebinding needs the same unsent owner, choice and physical reservations
//! that the host checked under exclusive custody. A later edit invalidates all.

use super::{digest, reservations};
use crate::{
    Result, StoreError, checkpoint, files, projection,
    selection::{self, read},
};
use ito_domain::{Creation, Desired, Recheck, Task};
use ito_ports::{
    files::{Manifest, Payload, ReplacementFiles},
    store::Claim,
};
use rusqlite::{Connection, params};

pub(crate) fn replacement_files(db: &Connection, task: &Task) -> Result<ReplacementFiles> {
    let (base, selected) = group(db, task)?;
    if selected.iter().all(|item| item.saved.is_none()) {
        return Ok((base, selected, Vec::new()));
    }
    let (_, reserved) = reservations(db, task.execution())?;
    Ok((base, selected, reserved))
}

// The caller verifies scope, ownership and the restore barrier in this snapshot.
fn group(db: &Connection, task: &Task) -> Result<(Manifest, Vec<Payload>)> {
    if task.is_frozen() {
        return Err(StoreError::RecoveryRequired);
    }
    let owner = task.execution();
    if task.recheck() != Recheck::Queued
        || task.creation() != Creation::Ready
        || task.last_attempt().is_some()
        || !task.writers().is_empty()
        || task.desired() == Desired::Removed
        || task.is_released()
        || projection::task(db, owner.task)?.as_ref() != Some(task)
        || projection::claim(db, task.download().output)? != Claim::held_by(task)
    {
        return Err(StoreError::StalePlan);
    }
    let choice = match task.selection() {
        Some(status) => selection::effective(db, task, status.key())?,
        None => selection::displaced_choice(db, task)?.ok_or(StoreError::StalePlan)?,
    };
    if task.inherited_selection() {
        checkpoint::check_payload_mapping(db, owner.id)?;
    }
    let base = files::load(db, owner.id)?.ok_or(StoreError::Corrupt)?;
    files::check_count(db, owner.id, base.artifacts.len())?;
    selection::check_claims(db, owner.id)?;
    let selected = read::existing(db, owner.id, choice.files())?;
    if selected.len() != choice.files().len()
        || (selected.iter().any(|p| p.saved.is_none())
            && selected.iter().any(|p| p.saved.is_some()))
    {
        return Err(StoreError::Corrupt);
    }
    Payload::check_group(&base, &selected).map_err(|_| StoreError::Corrupt)?;
    Ok((base, selected))
}

// The commit entry checks the grant and full write plan in this same
// transaction, then withdraws inherited progress and appends the event.
pub(crate) fn replace_missing(
    db: &Connection,
    task: &Task,
    base: &Manifest,
    before: &[Payload],
    after: &[Payload],
) -> Result<()> {
    let (expected, selected) = group(db, task)?;
    if expected != *base || selected != before {
        return Err(StoreError::StalePlan);
    }
    if before == after || after.len() != before.len() {
        return Err(StoreError::InvalidPlan);
    }
    Payload::check_group(base, after).map_err(|_| StoreError::InvalidPlan)?;
    let owner = task.execution();
    let mut update = db.prepare_cached(
        "UPDATE saved_files SET path=?1,inode=?2,object_token=?3,digest=?4
         WHERE task_id=?5 AND file_id=?6 AND file_token=?7 AND object_token=?8 AND digest=?9",
    )?;
    for (old, new) in before.iter().zip(after) {
        if old == new {
            continue;
        }
        let prior = old.saved.as_ref().ok_or(StoreError::InvalidPlan)?;
        let saved = new.saved.as_ref().ok_or(StoreError::InvalidPlan)?;
        if old.file_id != new.file_id
            || old.artifact != new.artifact
            || prior.inode.is_none()
            || prior.identity == saved.identity
            || prior.parent != saved.parent
            || saved.identity == old.artifact.identity
            || prior.path.rsplit_once('/').map(|(p, _)| p)
                != saved.path.rsplit_once('/').map(|(p, _)| p)
        {
            return Err(StoreError::InvalidPlan);
        }
        if update.execute(params![
            saved.path,
            saved
                .inode
                .ok_or(StoreError::InvalidPlan)?
                .get()
                .to_be_bytes(),
            saved.identity.get().to_be_bytes(),
            digest(owner.task, new, saved),
            owner.task.get(),
            old.file_id.get(),
            old.artifact.identity.get().to_be_bytes(),
            prior.identity.get().to_be_bytes(),
            digest(owner.task, old, prior)
        ])? != 1
        {
            return Err(StoreError::Corrupt);
        }
    }
    let ids = after.iter().map(|file| file.file_id).collect::<Vec<_>>();
    if read::existing(db, owner.id, &ids)? != after {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
