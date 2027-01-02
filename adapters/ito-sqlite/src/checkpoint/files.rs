//! Only the bitmap of the effective result can explain per-file counts.
//! A surviving meter or an older intact slot cannot replace that seal.

use super::{record, scope};
use crate::{Result, StoreError, projection, selection};
use ito_domain::{
    Attempt, Binding, BindingId, CheckpointSerial, CreateAttempt, FileProgress, ManifestId,
    SelectionKey, SelectionVersion, Task,
};
use ito_ports::{
    checkpoint::Checkpoint,
    store::{History, StoreEpoch},
};
use rusqlite::Connection;
use std::sync::Arc;

// The caller loads this authorized task in the same read transaction.
pub(crate) fn file_progress(
    db: &Connection,
    history: History,
    task: &Task,
) -> Result<Arc<[FileProgress]>> {
    let Some(status) = task.selection() else {
        return match selection::displaced_choice(db, task)? {
            Some(choice) => choice.file_progress(None).map_err(|_| StoreError::Corrupt),
            None => Ok(Arc::default()),
        };
    };
    let key = status.key();
    if task.progress().is_none() {
        return selection::effective(db, task, key)?
            .file_progress(None)
            .map_err(|_| StoreError::Corrupt);
    }
    let (_, saved) = seal(db, history, task, key.manifest_id)?;
    let choice = saved.selection();
    if task.checkpoint_serial().is_some() {
        // The local seal already loaded the layout and checked the claims.
        if choice.key() != key {
            return Err(StoreError::Corrupt);
        }
    } else {
        // A successor can renumber an inherited selection but cannot
        // change its layout or membership and retain the result.
        let current = selection::effective(db, task, key)?;
        if current.manifest() != choice.manifest() || current.files() != choice.files() {
            return Err(StoreError::Corrupt);
        }
    }
    choice
        .file_progress(Some(saved.verified()))
        .map_err(|_| StoreError::Corrupt)
}

fn seal(
    db: &Connection,
    history: History,
    task: &Task,
    manifest_id: ManifestId,
) -> Result<(StoreEpoch, Checkpoint)> {
    let owner = task.execution();
    let mut lookup = db.prepare_cached(
        "WITH head(source,serial) AS (
            SELECT ?1,?2 WHERE ?2 IS NOT NULL
            UNION ALL
            SELECT source,serial FROM required_sources WHERE execution_id=?1 AND ?2 IS NULL)
         SELECT x.*,c.issued_epoch,c.selection_version,c.serial,c.binding_id,b.attempt
           FROM head h JOIN executions x ON x.execution_id=h.source
           JOIN checkpoints c ON c.execution_id=x.execution_id AND c.serial=h.serial
           JOIN bindings b ON b.execution_id=x.execution_id AND b.binding_id=c.binding_id
          WHERE x.task_id=?3 AND x.instance_id=?4
            AND (x.execution_id=?1 OR
                 (x.active=0 AND b.active=0 AND x.generation<?5 AND x.instance_epoch<?6))
            AND NOT EXISTS (SELECT 1 FROM checkpoints newer
                             WHERE newer.execution_id=x.execution_id AND newer.serial>c.serial)",
    )?;
    let mut rows = lookup.query(rusqlite::params![
        owner.id.get(),
        task.checkpoint_serial().map(CheckpointSerial::get),
        owner.task.get(),
        owner.session.instance.get(),
        owner.generation.get(),
        owner.session.epoch.get(),
    ])?;
    let row = rows.next()?.ok_or(StoreError::Corrupt)?;
    let binding = Binding {
        attempt: CreateAttempt {
            execution: projection::execution(row)?,
            number: Attempt::new(row.get("attempt")?).ok_or(StoreError::Corrupt)?,
        },
        id: BindingId::new(row.get("binding_id")?).ok_or(StoreError::Corrupt)?,
    };
    let key = SelectionKey {
        manifest_id,
        selection_version: SelectionVersion::new(row.get("selection_version")?)
            .ok_or(StoreError::Corrupt)?,
    };
    let serial = CheckpointSerial::new(row.get("serial")?).ok_or(StoreError::Corrupt)?;
    // Restored observations still describe the original seal and its
    // context. This lookup grants no restart authority in the new epoch.
    let epoch = StoreEpoch::new(row.get("issued_epoch")?).ok_or(StoreError::Corrupt)?;
    if epoch.get() > history.epoch.get() || rows.next()?.is_some() {
        return Err(StoreError::Corrupt);
    }
    let group = scope::read(db, binding, key)?;
    let saved = record::exact(db, History { epoch, ..history }, task, &group, serial)?;
    Ok((epoch, saved))
}

// Without the original registration any open seal can have an unobserved
// tail, even before retirement. A confirmed drain preserves earlier gaps.
// Do not infer counters from the selected length or an arbitrary slot.
pub(super) fn totals(
    db: &Connection,
    history: History,
    task: &Task,
    registered: &[ito_domain::Session],
) -> Result<Option<ito_domain::SharingTotals>> {
    use ito_ports::checkpoint::MeterBaseline;
    let Some(latest) = task.latest_selection().filter(|_| !task.is_released()) else {
        return Ok(None);
    };
    let current = task.checkpoint_serial().is_some();
    if !current
        && !db
            .prepare_cached("SELECT 1 FROM required_sources WHERE execution_id=?1")?
            .exists([task.execution().id.get()])?
    {
        return Ok(None);
    }
    let (issued, saved) = seal(db, history, task, latest.manifest_id)?;
    let sample = match saved.baseline() {
        _ if issued != history.epoch => saved.stats().after_restore().totals(),
        MeterBaseline::Open(stats) if current && registered.contains(&task.execution().session) => {
            stats.totals()
        }
        MeterBaseline::Open(stats) => stats.clone().with_gap().totals(),
        MeterBaseline::Drained(stats) => stats.totals(),
    };
    Ok(Some(sample))
}

impl crate::SqliteStore {
    /// Read the original, verified meter for this exact revision. The
    /// caller must hold one metainfo workspace while decoding the seal.
    /// An older replayed row cannot acquire counters from today's writer.
    pub fn sharing_totals(
        &self,
        scope: ito_ports::acceptance::Scope,
        task_id: ito_domain::TaskId,
        revision: ito_domain::Revision,
    ) -> Result<Option<ito_domain::SharingTotals>> {
        let registered = match &self.process {
            Some(owner) => owner.registrations()?,
            None => Vec::new(),
        };
        self.read(|db| {
            crate::authority::check(db, scope)?;
            if !crate::authority::owns(db, scope, task_id)? {
                return Err(StoreError::Unauthorized);
            }
            let task = projection::task(db, task_id)?.ok_or(StoreError::Corrupt)?;
            if task.revision() != revision {
                return Ok(None);
            }
            totals(db, scope.history(), &task, &registered)
        })
    }
}
