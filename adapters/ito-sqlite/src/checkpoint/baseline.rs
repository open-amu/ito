//! Counters survive a selection change, but a different picker must never
//! inherit its bits. Rebuild each sample against its original file group.

use super::{Group, origin, record, scope};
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
        Some(head) => latest(db, history, task, &group, head).map(Some),
        None if task.execution().generation.get() == 1 => Ok(None),
        None => {
            // A rejected inherited choice can leave the replacement without
            // a first sample. Retain the original binding and its fence.
            let (source, serial) = origin::group(db, task, &group)?;
            let prior = record::exact(db, history, task.download(), &source, serial)?;
            Ok(Some(prior.baseline().clone()))
        }
    }
}

fn latest(
    db: &Connection,
    history: History,
    task: &Task,
    group: &Group,
    head: CheckpointSerial,
) -> Result<MeterBaseline> {
    let mut lookup = db.prepare_cached(
        "SELECT serial,selection_version,issued_epoch FROM checkpoints
         WHERE execution_id=?1 AND binding_id=?2 ORDER BY serial DESC LIMIT 2",
    )?;
    let mut rows = lookup.query([task.execution().id.get(), group.binding.id.get()])?;
    let mut row = rows.next()?.ok_or(StoreError::Corrupt)?;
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
            manifest_id: group.choice.manifest_id(),
            selection_version,
        };
        let saved = scope::read(db, group.binding, key)?;
        match record::exact(db, original, task.download(), &saved, serial) {
            Ok(snapshot) if issued != history.epoch => {
                return Ok(MeterBaseline::Open(snapshot.stats().after_restore()));
            }
            Ok(snapshot) => return Ok(snapshot.baseline().clone()),
            Err(StoreError::Corrupt | StoreError::StalePlan) => {
                row = rows.next()?.ok_or(StoreError::Corrupt)?;
            }
            Err(error) => return Err(error),
        }
    }
}
