//! Keep the newest intact predecessor when publishing a new checkpoint.
//! No old bitmap grants possession, even after every checksum matches.

mod bitmap;
mod completion;
pub(super) use completion::{check_completion, exact};
mod context;
mod counters;
mod fence;
mod slot;
#[cfg(test)]
mod tests;

use super::Group;
use crate::{Result, StoreError};
use ito_domain::{Binding, Download, ExecutionId, Generation, Selection};
use ito_ports::{
    checkpoint::Checkpoint,
    files::{Manifest, Payload},
    store::History,
};
use rusqlite::{Connection, OptionalExtension, params};
use slot::Slot;

// Decode one serial only. The caller determines if this is the
// designated head or an older slot usable as a meter fallback.
pub(super) fn read(
    db: &Connection,
    history: History,
    download: Download,
    group: &Group,
    serial: ito_domain::CheckpointSerial,
) -> Result<Checkpoint> {
    let context = context::fingerprint(
        history,
        download,
        group.binding,
        &group.choice,
        &group.base,
        &group.payloads,
    );
    let mut lookup = db.prepare_cached(
        "SELECT * FROM checkpoints WHERE execution_id=?1 AND serial=?2
            AND issued_epoch=?3 AND binding_id=?4 AND selection_version=?5",
    )?;
    let mut rows = lookup.query([
        group.binding.attempt.execution.id.get(),
        serial.get(),
        history.epoch.get(),
        group.binding.id.get(),
        group.choice.selection_version().get(),
    ])?;
    let row = rows.next()?.ok_or(StoreError::StalePlan)?;
    Slot::read(row)?.decode(db, group.binding, &group.choice, context)
}

// Caller holds the original task transaction. Read both slots before
// inserting so a corrupt latest copy cannot evict the good fallback.
fn predecessor(db: &Connection, execution_id: u64, serial: u64) -> Result<Option<u64>> {
    let mut lookup = db.prepare_cached(
        "SELECT * FROM checkpoints WHERE execution_id=?1 ORDER BY serial DESC LIMIT 2",
    )?;
    let mut rows = lookup.query([execution_id])?;
    let mut saw_head = false;
    while let Some(row) = rows.next()? {
        if !saw_head {
            let last: u64 = row.get("serial")?;
            if last.checked_add(1) != Some(serial) {
                return Err(StoreError::StalePlan);
            }
            saw_head = true;
        }
        match Slot::read(row) {
            Ok(previous) => return Ok(Some(previous.serial())),
            Err(StoreError::Corrupt) => continue,
            Err(error) => return Err(error),
        }
    }
    if !saw_head && serial != 1 {
        return Err(StoreError::StalePlan);
    }
    Ok(None)
}

// The first sample carries the cumulative baseline. Earlier executions
// with interrupted rechecks never had slots of their own, so one indexed
// lookup reaches the last writer whose candidates were actually needed.
fn retire_source(db: &Connection, execution: ExecutionId) -> Result<()> {
    // A retirement can precede the first observation, including a
    // create with no reply. Such a handoff owns no earlier meter slot.
    if db.prepare_cached(
        "SELECT 1 FROM retirements WHERE execution_id=?1 AND meter_execution IS NULL AND meter_serial IS NULL",
    )?.exists([execution.get()])? {
        return Ok(());
    }
    let (source, count): (u64, usize) = db
        .query_row(
            "WITH sources(execution_id,checkpoint_execution,serial) AS (
                SELECT execution_id,checkpoint_execution,serial FROM restarts WHERE execution_id=?1
                UNION ALL
                SELECT execution_id,meter_execution,meter_serial FROM retirements WHERE execution_id=?1)
             SELECT r.checkpoint_execution,count(*) FROM sources r
             JOIN executions x ON x.execution_id=r.execution_id
             JOIN executions p ON p.execution_id=r.checkpoint_execution
             JOIN checkpoints c ON c.execution_id=p.execution_id
             WHERE r.execution_id=?1 AND x.active=1 AND p.active=0
               AND p.task_id=x.task_id AND p.instance_id=x.instance_id
               AND p.generation<x.generation AND p.instance_epoch<x.instance_epoch
             GROUP BY r.execution_id
             HAVING count(*) BETWEEN 1 AND 2 AND max(c.serial=r.serial)=1",
            [execution.get()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or(StoreError::Corrupt)?;
    if db.execute("DELETE FROM checkpoints WHERE execution_id=?1", [source])? != count {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(super) fn save(
    db: &Connection,
    history: History,
    download: Download,
    checkpoint: &Checkpoint,
    base: &Manifest,
    payloads: &[Payload],
) -> Result<()> {
    let binding = checkpoint.binding();
    let execution_id = binding.attempt.execution.id.get();
    let choice = checkpoint.selection();
    Payload::check_group(base, payloads).map_err(|_| StoreError::InvalidPlan)?;
    if !payloads
        .iter()
        .map(|file| file.file_id)
        .eq(choice.files().iter().copied())
    {
        return Err(StoreError::InvalidPlan);
    }
    let previous = predecessor(db, execution_id, checkpoint.serial().get())?;
    let context = context::fingerprint(history, download, binding, choice, base, payloads);
    let slot = Slot::encode(
        checkpoint,
        context,
        fence::watermark(db, checkpoint.baseline())?,
    );
    slot.insert(db, history, checkpoint)?;
    let owner = binding.attempt.execution;
    if owner.generation != Generation::FIRST && slot.serial() == 1 {
        retire_source(db, owner.id)?;
    }
    db.execute(
        "DELETE FROM checkpoints WHERE execution_id=?1 AND serial!=?2 AND serial IS NOT ?3",
        params![execution_id, slot.serial(), previous],
    )?;
    Ok(())
}

pub(super) fn load(
    db: &Connection,
    history: History,
    download: Download,
    binding: Binding,
    choice: &Selection,
    base: &Manifest,
    payloads: &[Payload],
) -> Result<Checkpoint> {
    let context = context::fingerprint(history, download, binding, choice, base, payloads);
    let mut lookup = db.prepare_cached(
        "SELECT * FROM checkpoints WHERE execution_id=?1 AND issued_epoch=?2
            AND binding_id=?3 AND selection_version=?4 ORDER BY serial DESC LIMIT 2",
    )?;
    let mut rows = lookup.query([
        binding.attempt.execution.id.get(),
        history.epoch.get(),
        binding.id.get(),
        choice.selection_version().get(),
    ])?;
    let mut failure = StoreError::StalePlan;
    while let Some(row) = rows.next()? {
        match Slot::read(row).and_then(|slot| slot.decode(db, binding, choice, context)) {
            Ok(checkpoint) => return Ok(checkpoint),
            Err(StoreError::Corrupt) => failure = StoreError::Corrupt,
            Err(StoreError::StalePlan) => continue,
            Err(error) => return Err(error),
        }
    }
    Err(failure)
}
