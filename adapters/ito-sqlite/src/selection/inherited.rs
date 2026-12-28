//! A parked successor has no selection rows until dispatch. Resolve its
//! predecessor's selected IDs against the successor's own live claims.

use super::{check_claims, preselection, read};
use crate::{Result, SqliteStore, StoreError, authority, checkpoint, files, projection};
use ito_domain::Task;
use ito_ports::{
    files::{Manifest, Payload},
    store::{Claim, History},
};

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
            let owner = task.execution();
            if !task.inherited_selection()
                || task.is_frozen()
                || projection::task(db, owner.task)?.as_ref() != Some(task)
                || projection::claim(db, task.download().output)? != Claim::held_by(task)
            {
                return Err(StoreError::StalePlan);
            }
            let base = files::load(db, owner.id)?.ok_or(StoreError::Corrupt)?;
            files::check_count(db, owner.id, base.artifacts.len())?;
            checkpoint::check_payload_mapping(db, owner.id)?;
            check_claims(db, owner.id)?;
            let choice = preselection::load_default(db, owner.id)?;
            let payloads = read::existing(db, owner.id, choice.files())?;
            if payloads.len() != choice.files().len() {
                return Err(StoreError::Corrupt);
            }
            Payload::check_group(&base, &payloads).map_err(|_| StoreError::Corrupt)?;
            Ok((base, payloads))
        })
    }
}
