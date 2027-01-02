//! The accepted path and native ID follow the immutable task/file token.
//! Directory scans cannot alter a checkpoint or create a new reservation.

mod inventory;
mod materialize;
#[cfg(test)]
pub(crate) use materialize::confirm;
mod replacement;
pub(crate) use inventory::{locations, retire, validate, visit};
pub(crate) use replacement::{replace_missing, replacement_files};

use crate::{Result, StoreError, columns, sources::metainfo};
use ito_domain::{Execution, FileId, Selection, TaskId};
use ito_ports::files::{FileIdentity, Payload, PayloadNames, SavedFile};
use rusqlite::{Connection, Row, params};
use sha2::{Digest, Sha256};

fn digest(task: TaskId, payload: &Payload, saved: &SavedFile) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"ito/saved-file/1");
    hash.update(task.get().to_be_bytes());
    hash.update(payload.file_id.get().to_be_bytes());
    hash.update(payload.artifact.identity.get().to_be_bytes());
    hash.update(saved.parent.get().to_be_bytes());
    hash.update(saved.identity.get().to_be_bytes());
    hash.update(
        saved
            .inode
            .map_or(0, core::num::NonZeroU128::get)
            .to_be_bytes(),
    );
    hash.update(saved.path.as_bytes());
    hash.finalize().into()
}

fn folder(path: &str) -> Option<&str> {
    path.split_once('/').map(|(top, _)| top)
}

// Older schema checks, independent hosts without display metadata and
// released receipts need only the stable identity of the internal claim.
pub(super) fn payload(row: &Row<'_>) -> Result<Payload> {
    let file_id = FileId::new(u64::from_be_bytes(columns::fixed(row, "file_id")?))
        .ok_or(StoreError::Corrupt)?;
    let token = FileIdentity::new(u128::from_be_bytes(columns::fixed(row, "file_token")?))
        .ok_or(StoreError::Corrupt)?;
    let mut item = Payload::new(file_id, token);
    if row.as_ref().column_index("slot").is_err() {
        return Ok(item);
    }
    let task = row.get::<_, Option<u64>>("task_id")?;
    let slot = row.get::<_, Option<u64>>("slot")?;
    let Some(id) = task else {
        return if slot.is_none() {
            Ok(item)
        } else {
            Err(StoreError::Corrupt)
        };
    };
    if slot != Some(file_id.get()) {
        return Err(StoreError::Corrupt);
    }
    let task = TaskId::new(id).ok_or(StoreError::Corrupt)?;
    let saved = SavedFile {
        parent: FileIdentity::new(u128::from_be_bytes(columns::fixed(row, "parent_token")?))
            .ok_or(StoreError::Corrupt)?,
        identity: FileIdentity::new(u128::from_be_bytes(columns::fixed(row, "object_token")?))
            .ok_or(StoreError::Corrupt)?,
        path: columns::path(row)?,
        inode: columns::inode(row)?,
    };
    saved.check().map_err(|_| StoreError::Corrupt)?;
    if (saved.inode.is_none() && saved.identity != token)
        || folder(&saved.path).is_some() != columns::flag(row.get("multi_file")?)?
        || digest(task, &item, &saved) != columns::fixed::<32>(row, "digest")?
    {
        return Err(StoreError::Corrupt);
    }
    item.saved = Some(saved);
    Ok(item)
}

pub(super) fn names(
    db: &Connection,
    owner: Execution,
    choice: &Selection,
    existing: &[Payload],
) -> Result<Option<PayloadNames>> {
    let Some(files) = metainfo::missing_names(db, owner.task, choice, existing)? else {
        return Ok(None);
    };
    let (folder, reserved) = reservations(db, owner)?;
    Ok(Some(PayloadNames {
        files,
        folder,
        reserved,
    }))
}

fn reservations(db: &Connection, owner: Execution) -> Result<(Option<String>, Vec<String>)> {
    // A later choice can exclude every earlier member. Even then use
    // the directory allocated by the first successful selection.
    let mut reserved = Vec::new();
    let first = inventory::visit(db, owner.id, |item| {
        if let Some(saved) = item.saved {
            reserved.push(saved.path);
        }
        Ok(())
    })?;
    reserved.sort_unstable();
    Ok((first, reserved))
}

// Validate every newly pinned member, including the shared top directory.
// The root may have shortened a component or chosen a collision suffix.
pub(super) fn insert(
    db: &Connection,
    task: TaskId,
    item: &Payload,
    names: Option<&mut PayloadNames>,
) -> Result<()> {
    let (saved, names) = match (&item.saved, names) {
        (None, None) => return Ok(()),
        (Some(saved), Some(names)) => (saved, names),
        _ => return Err(StoreError::InvalidPlan),
    };
    saved.check().map_err(|_| StoreError::InvalidPlan)?;
    if saved.identity != item.artifact.identity {
        return Err(StoreError::InvalidPlan);
    }
    let proposed = names
        .files
        .binary_search_by_key(&item.file_id.get(), |f| f.file_id.get())
        .map_err(|_| StoreError::InvalidPlan)?;
    if saved.inode.is_none() && names.files[proposed].bytes == 0 {
        return Err(StoreError::InvalidPlan);
    }
    match (folder(&names.files[proposed].path), folder(&saved.path)) {
        (None, None) if names.folder.is_none() => {}
        (Some(_), Some(top)) if names.folder.is_none() => names.folder = Some(top.to_owned()),
        (Some(_), Some(top)) if names.folder.as_deref() == Some(top) => {}
        _ => return Err(StoreError::InvalidPlan),
    }
    if db.prepare_cached(
        "INSERT INTO saved_files(task_id,file_id,file_token,object_token,path,inode,digest,parent_token)
         VALUES(?1,?2,?3,?3,?4,?5,?6,?7)")?.execute(
        params![
            task.get(),
            item.file_id.get(),
            item.artifact.identity.get().to_be_bytes(),
            saved.path,
            saved.inode.map(|id|id.get().to_be_bytes()),
            digest(task, item, saved),
            saved.parent.get().to_be_bytes(),
        ],
    )? != 1
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
