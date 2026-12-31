//! A refused selection cannot be sent again. If its original files
//! return, the next execution can inherit the same IDs at first dispatch.

use super::{check_claims, preselection, read};
use crate::{Result, SqliteStore, StoreError, authority, checkpoint, files, projection, recovery};
use ito_domain::{
    Creation, Desired, ExecutionId, ManifestId, Selection, SelectionKey, SelectionVersion, Task,
};
use ito_ports::{
    files::{Manifest, Payload},
    store::{Claim, History},
};
use rusqlite::Connection;

fn source(db: &Connection, task: &Task) -> Result<Option<(ExecutionId, SelectionKey)>> {
    if task.is_released()
        || task.is_frozen()
        || task.desired() == Desired::Removed
        || task.selection().is_some()
    {
        return Ok(None);
    }
    let sql = match task.creation() {
        Creation::Bound(..) if task.latest_selection().is_some() => {
            "SELECT execution_id,manifest_id,selection_version FROM displaced_choices
             WHERE execution_id=?1"
        }
        Creation::Ready
            if task.needs_full_recheck()
                && task.last_attempt().is_none()
                && task.latest_selection().is_none() =>
        {
            "SELECT h.selection_execution,h.manifest_id,h.selection_version
             FROM execution_handoffs h JOIN retirements r USING(execution_id)
             WHERE h.execution_id=?1 AND r.manifest_id IS NULL AND h.manifest_id IS NOT NULL"
        }
        _ => return Ok(None),
    };
    let mut query = db.prepare_cached(sql)?;
    let mut rows = query.query([task.execution().id.get()])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let owner = ExecutionId::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
    let key = SelectionKey {
        manifest_id: ManifestId::new(row.get(1)?).ok_or(StoreError::Corrupt)?,
        selection_version: SelectionVersion::new(row.get(2)?).ok_or(StoreError::Corrupt)?,
    };
    if task.latest_selection().is_some_and(|latest| latest != key) {
        return Err(StoreError::Corrupt);
    }
    Ok(Some((owner, key)))
}

pub(crate) fn displaced(db: &Connection, task: &Task) -> Result<Option<ManifestId>> {
    Ok(source(db, task)?.map(|(_, key)| key.manifest_id))
}

// A missing file still belongs to the user's last unsent selection. No
// priority readback or checkpoint can be inferred from that membership.
pub(crate) fn displaced_choice(db: &Connection, task: &Task) -> Result<Option<Selection>> {
    let Some((owner, key)) = source(db, task)? else {
        return Ok(None);
    };
    if owner != task.execution().id {
        checkpoint::check_payload_mapping(db, task.execution().id)?;
    }
    let choice = preselection::load(db, owner, key.selection_version)?;
    if choice.key() != key {
        return Err(StoreError::Corrupt);
    }
    Ok(Some(choice))
}

impl SqliteStore {
    /// Resolve a never-sent choice against the current output claim for
    /// a physical probe only. Dispatch still needs a fresh grant and pins.
    pub fn displaced_files(
        &self,
        history: History,
        task: &Task,
    ) -> Result<(Manifest, Vec<Payload>)> {
        self.read(|db| {
            authority::check_history(db, history)?;
            if !recovery::can_dispatch(db)? {
                return Err(StoreError::RecoveryRequired);
            }
            let current = task.execution();
            if projection::task(db, current.task)?.as_ref() != Some(task)
                || projection::claim(db, task.download().output)? != Claim::held_by(task)
            {
                return Err(StoreError::StalePlan);
            }
            let choice = displaced_choice(db, task)?.ok_or(StoreError::StalePlan)?;
            let base = files::load(db, current.id)?.ok_or(StoreError::Corrupt)?;
            files::check_count(db, current.id, base.artifacts.len())?;
            check_claims(db, current.id)?;
            let payloads = read::existing(db, current.id, choice.files())?;
            if payloads.len() != choice.files().len()
                || payloads.iter().any(|item| item.saved.is_none())
            {
                return Err(StoreError::Corrupt);
            }
            Payload::check_group(&base, &payloads).map_err(|_| StoreError::Corrupt)?;
            Ok((base, payloads))
        })
    }
}
