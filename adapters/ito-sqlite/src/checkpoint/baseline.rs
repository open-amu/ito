//! Counters survive a selection change, but a different picker must never
//! inherit its bits. Rebuild each sample against its original file group.

use super::{origin, record, scope};
use crate::{Result, StoreError};
use ito_domain::{CheckpointSerial, SelectionKey, SelectionVersion, Task};
use ito_ports::{
    checkpoint::MeterBaseline,
    store::{History, StoreEpoch},
};
use rusqlite::Connection;

pub(super) fn load(
    db: &Connection,
    history: History,
    task: &Task,
) -> Result<Option<MeterBaseline>> {
    let group = scope::current(db, history, task)?;
    match task.checkpoint_serial() {
        Some(head) => latest(
            db,
            history,
            task,
            group.binding,
            group.choice.manifest_id(),
            head,
        )
        .map(Some),
        None if task.execution().generation.get() == 1 => Ok(None),
        None if task.needs_full_recheck() => retired(db, history, task, group.choice.manifest_id()),
        None => {
            // A rejected inherited choice can leave the replacement without
            // a first sample. Retain the original binding and its fence.
            let (source, serial) = origin::group(db, task, &group)?;
            let prior = record::exact(db, history, task, &source, serial)?;
            Ok(Some(prior.baseline().clone()))
        }
    }
}

fn latest(
    db: &Connection,
    history: History,
    task: &Task,
    binding: ito_domain::Binding,
    manifest_id: ito_domain::ManifestId,
    head: CheckpointSerial,
) -> Result<MeterBaseline> {
    let mut lookup = db.prepare_cached(
        "SELECT serial,selection_version,issued_epoch FROM checkpoints
         WHERE execution_id=?1 AND binding_id=?2 ORDER BY serial DESC LIMIT 2",
    )?;
    let mut rows = lookup.query([binding.attempt.execution.id.get(), binding.id.get()])?;
    let mut row = rows.next()?.ok_or(StoreError::Corrupt)?;
    // An interrupted restart can retire with the older of two slots.
    // Skip the displaced head even if repaired. A live writer must still
    // name its newest slot.
    if binding.attempt.execution.id != task.execution().id && row.get::<_, u64>(0)? > head.get() {
        row = rows.next()?.ok_or(StoreError::Corrupt)?;
    }
    if row.get::<_, u64>(0)? != head.get() {
        return Err(StoreError::Corrupt);
    }
    loop {
        let serial = CheckpointSerial::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
        let selection_version = SelectionVersion::new(row.get(1)?).ok_or(StoreError::Corrupt)?;
        // The current grant has already been surveyed and confirmed. An
        // earlier epoch can supply qualified totals, never restart authority.
        let issued = StoreEpoch::new(row.get(2)?).ok_or(StoreError::Corrupt)?;
        if issued.get() > history.epoch.get() {
            return Err(StoreError::Corrupt);
        }
        let original = History {
            epoch: issued,
            ..history
        };
        let key = SelectionKey {
            manifest_id,
            selection_version,
        };
        let saved = scope::read(db, binding, key)?;
        match record::read(db, original, task.download(), &saved, serial) {
            Ok(snapshot) => {
                if serial == head {
                    record::check_completion(task, &snapshot)?;
                }
                if issued != history.epoch {
                    return Ok(MeterBaseline::Open(snapshot.stats().after_restore()));
                }
                return Ok(snapshot.baseline().clone());
            }
            Err(StoreError::Corrupt | StoreError::StalePlan) => {
                row = rows.next()?.ok_or(StoreError::Corrupt)?;
            }
            Err(error) => return Err(error),
        }
    }
}

// The last sealed meter can predate several unanswered creates. Follow
// the one immutable pointer, never a picker or an inferred file mapping.
pub(super) fn retired(
    db: &Connection,
    history: History,
    task: &Task,
    manifest: ito_domain::ManifestId,
) -> Result<Option<MeterBaseline>> {
    use ito_domain::{Attempt, Binding, BindingId, CreateAttempt};
    let owner = task.execution();
    let mut statement = db.prepare_cached(
        "SELECT r.meter_execution,r.meter_serial,x.*,b.binding_id,b.attempt
           FROM retirements r
           LEFT JOIN executions x ON x.execution_id=r.meter_execution AND x.active=0
           LEFT JOIN checkpoints c ON c.execution_id=x.execution_id AND c.serial=r.meter_serial
           LEFT JOIN bindings b ON b.binding_id=c.binding_id AND b.execution_id=x.execution_id AND b.active=0
          WHERE r.execution_id=?1"
    )?;
    let mut rows = statement.query([owner.id.get()])?;
    let row = rows.next()?.ok_or(StoreError::Corrupt)?;
    let source = row.get::<_, Option<u64>>(0)?;
    let serial = row.get::<_, Option<u64>>(1)?;
    if source.is_none() && serial.is_none() {
        return Ok(None);
    }
    let head = serial
        .and_then(CheckpointSerial::new)
        .ok_or(StoreError::Corrupt)?;
    let execution = crate::projection::execution(row)?;
    if source != Some(execution.id.get())
        || execution.task != owner.task
        || execution.session.instance != owner.session.instance
        || execution.session.epoch.get() >= owner.session.epoch.get()
        || execution.generation.get() >= owner.generation.get()
    {
        return Err(StoreError::Corrupt);
    }
    let binding = Binding {
        attempt: CreateAttempt {
            execution,
            number: Attempt::new(row.get("attempt")?).ok_or(StoreError::Corrupt)?,
        },
        id: BindingId::new(row.get("binding_id")?).ok_or(StoreError::Corrupt)?,
    };
    latest(db, history, task, binding, manifest, head).map(Some)
}
