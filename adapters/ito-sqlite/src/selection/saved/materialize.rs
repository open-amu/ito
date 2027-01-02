//! A path reservation is not a physical object. Record its first durable
//! identity once, without changing its logical claim or checkpoint key.

use super::{digest, payload};
use crate::{Result, SqliteStore, StoreError, recovery};
use core::num::NonZeroU128;
use ito_domain::TaskId;
use ito_ports::{
    files::{FileIdentity, Manifest, MaterializationStore, Payload},
    store::StoreFailure,
};
use rusqlite::{Connection, params};

// Resolve the active claim directly by token. Traversing the entire
// manifest for every first write would be quadratic for many boundaries.
fn current(
    db: &Connection,
    base: (FileIdentity, FileIdentity),
    item: &Payload,
) -> Result<(TaskId, Option<NonZeroU128>)> {
    let expected = item.saved.as_ref().ok_or(StoreError::InvalidPlan)?;
    if !recovery::can_dispatch(db)? {
        return Err(StoreError::RecoveryRequired);
    }
    let mut query = db.prepare_cached(
        "SELECT p.* FROM payload_claims pc
          JOIN payload_locations p USING(execution_id,file_token)
          JOIN executions x USING(execution_id,task_id)
          JOIN claims c USING(execution_id,task_id)
          JOIN tasks t USING(task_id,output_id)
          JOIN file_manifests f USING(execution_id)
          JOIN file_claims k USING(execution_id,container_token)
         WHERE pc.file_token=?1 AND p.file_id=?2 AND f.root_token=?3
           AND f.container_token=?4 AND k.ordinal=0
           AND x.active=1 AND t.desired!='removed' AND t.released=0 AND t.frozen_after_restore=0",
    )?;
    let mut rows = query.query(params![
        item.artifact.identity.get().to_be_bytes(),
        item.file_id.get().to_be_bytes(),
        base.0.get().to_be_bytes(),
        base.1.get().to_be_bytes(),
    ])?;
    let row = rows.next()?.ok_or(StoreError::StalePlan)?;
    let task = TaskId::new(row.get("task_id")?).ok_or(StoreError::Corrupt)?;
    let mut actual = payload(row)?;
    let saved = actual.saved.as_mut().ok_or(StoreError::Corrupt)?;
    let inode = saved.inode;
    // A pending copy held by the session can outlive confirmation.
    // A confirmed copy must match the same durable inode on every call.
    if expected.inode.is_none() {
        saved.inode = None;
    }
    if actual != *item {
        return Err(StoreError::StalePlan);
    }
    Ok((task, inode))
}

pub(crate) fn confirm(
    db: &Connection,
    base: (FileIdentity, FileIdentity),
    item: &Payload,
    observed: NonZeroU128,
) -> Result<()> {
    let (task, prior) = current(db, base, item)?;
    if let Some(number) = prior {
        return if number == observed {
            Ok(())
        } else {
            Err(StoreError::StalePlan)
        };
    }
    let saved = item.saved.as_ref().ok_or(StoreError::InvalidPlan)?;
    let mut bound = saved.clone();
    bound.inode = Some(observed);
    if db
        .prepare_cached(
            "UPDATE saved_files SET inode=?1,digest=?2
          WHERE task_id=?3 AND file_id=?4 AND inode IS NULL AND digest=?5",
        )?
        .execute(params![
            observed.get().to_be_bytes(),
            digest(task, item, &bound),
            task.get(),
            item.file_id.get(),
            digest(task, item, saved)
        ])?
        != 1
        || current(db, base, item)? != (task, Some(observed))
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

impl MaterializationStore for SqliteStore {
    fn materialize(
        &self,
        base: &Manifest,
        item: &Payload,
        observed: Option<NonZeroU128>,
    ) -> std::result::Result<Option<NonZeroU128>, StoreFailure> {
        let base = (base.root, base.container);
        let Some(number) = observed else {
            return self
                .read(|db| current(db, base, item).map(|(_, inode)| inode))
                .map_err(Into::into);
        };
        let item = item.clone();
        self.writer
            .transact(move |db| confirm(db, base, &item, number))?;
        Ok(Some(number))
    }
}
