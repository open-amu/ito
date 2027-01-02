//! Install the complete replacement after the immutable receipt. Check
//! every envelope before the event can make this version observable.

use super::{Edit, encode, latest, read};
use crate::{Result, StoreError, authority};
use ito_domain::TaskId;
use ito_ports::{
    acceptance::{Receipt, Scope},
    sources::{SealedSources, SourceKind, TrackerBatch},
};
use rusqlite::{Connection, params};

fn roles(db: &Connection, task: TaskId, batch: Option<&SealedSources>) -> Result<()> {
    let mut query = db.prepare_cached(
        "SELECT kind,tier FROM network_sources
         WHERE task_id=?1 AND kind!='tracker' ORDER BY ordinal",
    )?;
    let mut rows = query.query([task.get()])?;
    for entry in batch
        .into_iter()
        .flat_map(SealedSources::entries)
        .filter(|e| e.kind() != SourceKind::Tracker)
    {
        let row = rows.next()?.ok_or(StoreError::InvalidPlan)?;
        if read::kind(row.get_ref("kind")?)? != entry.kind()
            || row.get::<_, u16>("tier")? != entry.tier()
        {
            return Err(StoreError::InvalidPlan);
        }
    }
    if rows.next()?.is_some() {
        return Err(StoreError::InvalidPlan);
    }
    Ok(())
}

pub(crate) fn edit_trackers(
    db: &Connection,
    scope: Scope,
    receipt: Receipt,
    batch: Option<&SealedSources>,
) -> Result<()> {
    authority::check(db, scope)?;
    let task = receipt.task;
    if !authority::owns(db, scope, task)?
        || receipt.window.history != scope.history()
        || receipt.epoch != scope.epoch
    {
        return Err(StoreError::Unauthorized);
    }
    let edit = {
        let mut query = db.prepare_cached(
            "SELECT i.* FROM tracker_source_inventory i JOIN pending_tracker_edits p
              USING(task_id,control_version,operation_id)
             WHERE i.task_id=?1 AND i.control_version=?2 AND i.operation_id=?3
               AND i.profile_id=?4 AND i.principal_id=?5 AND i.store_epoch=?6 AND i.window_id=?7
               AND i.request_id=?8 AND i.revision=?9 AND i.seq=?10",
        )?;
        let mut rows = query.query(params![
            task.get(),
            receipt.control_version.get(),
            receipt.operation.get(),
            scope.profile.get(),
            scope.principal.get(),
            scope.epoch.get(),
            receipt.window.serial,
            receipt.request.get(),
            receipt.revision.get(),
            receipt.sequence
        ])?;
        Edit::parse(rows.next()?.ok_or(StoreError::InvalidPlan)?)?
    };
    if TrackerBatch::of(batch) != edit.batch
        || batch.is_some_and(|set| set.binding() != edit.binding)
    {
        return Err(StoreError::InvalidPlan);
    }
    roles(db, task, batch)?;
    db.execute("DELETE FROM tracker_sources WHERE task_id=?1", [task.get()])?;
    if let Some(batch) = batch {
        let mut insert = db.prepare_cached(
            "INSERT INTO tracker_sources(task_id,control_version,ordinal,kind,tier,digest,ciphertext)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
        )?;
        for (ordinal, entry) in (1u16..).zip(batch.entries()) {
            if insert.execute(params![
                task.get(),
                edit.version,
                ordinal,
                encode(entry.kind()),
                entry.tier(),
                edit.proof(ordinal, entry),
                entry.ciphertext()
            ])? != 1
            {
                return Err(StoreError::Corrupt);
            }
        }
    }
    // Compare one row at a time. Do not retain two maximum-size batches.
    let stored = latest(db, task)?.ok_or(StoreError::Corrupt)?;
    if stored.retired || stored.binding != edit.binding || stored.digest != edit.digest {
        return Err(StoreError::Corrupt);
    }
    let mut entries = batch.into_iter().flat_map(SealedSources::entries);
    stored.scan(db, |entry| {
        if entries.next() != Some(&entry) {
            return Err(StoreError::Corrupt);
        }
        Ok(())
    })
}
