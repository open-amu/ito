//! A parked successor has no selection rows until dispatch. Resolve its
//! predecessor's selected IDs against the successor's own live claims.

use super::{check_claims, preselection, read};
use crate::{Result, SqliteStore, StoreError, authority, checkpoint, files, projection};
use ito_domain::{ExecutionId, Selection, SelectionVersion, Task};
use ito_ports::{
    files::{Manifest, Payload},
    store::{Claim, History},
};
use rusqlite::Connection;

impl SqliteStore {
    /// Read the inherited group for a temporary file audit before dispatch.
    /// This grants no access and reserves no writer. Read the task again
    /// after a stale plan, including when another choice superseded it.
    pub fn inherited_files(
        &self,
        history: History,
        task: &Task,
    ) -> Result<(Manifest, Vec<Payload>)> {
        self.read(|db| {
            authority::check_history(db, history)?;
            if projection::task(db, task.execution().task)?.as_ref() != Some(task)
                || projection::claim(db, task.download().output)? != Claim::held_by(task)
            {
                return Err(StoreError::StalePlan);
            }
            let (_, base, payloads) = inherited_group(db, task)?;
            Ok((base, payloads))
        })
    }
}

/// Call only after loading the authorized task and claim in this snapshot.
pub(crate) fn inherited_base(
    db: &Connection,
    task: &Task,
) -> Result<(Manifest, ExecutionId, SelectionVersion)> {
    if !task.inherited_selection() || task.is_frozen() {
        return Err(StoreError::StalePlan);
    }
    let owner = task.execution().id;
    let base = files::load(db, owner)?.ok_or(StoreError::Corrupt)?;
    files::check_count(db, owner, base.artifacts.len())?;
    checkpoint::check_payload_mapping(db, owner)?;
    check_claims(db, owner)?;
    let (source, selected) = preselection::default_source(db, owner)?;
    Ok((base, source, selected))
}

pub(crate) fn inherited_group(
    db: &Connection,
    task: &Task,
) -> Result<(Selection, Manifest, Vec<Payload>)> {
    let (base, source, selected) = inherited_base(db, task)?;
    let previous = preselection::load(db, source, selected)?;
    let key = task.latest_selection().ok_or(StoreError::Corrupt)?;
    if previous.manifest_id() != key.manifest_id {
        return Err(StoreError::Corrupt);
    }
    // The default always starts at version one, even after a replacement.
    let choice = Selection::rebuild(previous.manifest(), key.selection_version, previous.files())
        .map_err(|_| StoreError::Corrupt)?;
    let payloads = read::existing(db, task.execution().id, choice.files())?;
    if payloads.len() != choice.files().len() {
        return Err(StoreError::Corrupt);
    }
    Payload::check_group(&base, &payloads).map_err(|_| StoreError::Corrupt)?;
    Ok((choice, base, payloads))
}
