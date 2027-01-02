//! Only an unbroken managed history and a complete clean original can
//! supply an inventory independent of the backup. Never infer an exit here.

#[cfg(test)]
mod tests;

use super::{file, schema};
use crate::{
    Result, StoreError, authority, files, process_lock::Reservation, projection, recovery, shutdown,
};
use ito_domain::{Execution, Session, TaskId};
use ito_ports::{
    files::{Artifact, Manifest},
    store::History,
};
use rusqlite::Connection;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const EXECUTIONS: usize = 1024;

/// A bounded inventory taken under both locks before an in-place restore.
/// The restoring reservation retains it until close. Every execution,
/// including earlier generations and released tasks, counts toward 1,024.
/// A caller must still verify the physical root and the restored history.
pub struct RestoreInventory {
    /// Original history of both the displaced owner and the backup.
    pub previous: History,
    /// Initial watermark assigned by the new history before admission.
    pub watermark: u64,
    /// Sessions in the independent original including later dispatches.
    pub sessions: Vec<Session>,
    /// Task and complete group identities in the independent original.
    pub containers: Vec<(TaskId, Manifest)>,
    /// Original task numbers absent from the backup.
    pub additional: Vec<TaskId>,
    /// Correlation for one opening only. Grants no authority.
    pub nonce: [u8; 16],
}

#[derive(PartialEq, Eq)]
struct Entry {
    execution: Execution,
    manifest: Manifest,
}

fn entries(db: &Connection) -> Result<BTreeMap<u64, Entry>> {
    let mut query = db.prepare(
        "SELECT execution_id,task_id,generation,instance_id,instance_epoch
         FROM executions ORDER BY execution_id LIMIT ?1",
    )?;
    let mut rows = query.query([EXECUTIONS + 1])?;
    let mut entries = BTreeMap::new();
    let mut remaining = 1024_usize * 1024;
    while let Some(row) = rows.next()? {
        if entries.len() == EXECUTIONS {
            return Err(StoreError::OutOfRange);
        }
        let execution = projection::execution(row)?;
        let manifest = files::load(db, execution.id)?.ok_or(StoreError::Corrupt)?;
        let artifacts = manifest
            .artifacts
            .capacity()
            .checked_mul(size_of::<Artifact>())
            .ok_or(StoreError::OutOfRange)?;
        remaining = remaining
            .checked_sub(artifacts)
            .ok_or(StoreError::OutOfRange)?;
        for file in &manifest.artifacts {
            remaining = remaining
                .checked_sub(file.target.path.capacity())
                .and_then(|left| left.checked_sub(file.key.capacity()))
                .ok_or(StoreError::OutOfRange)?;
        }
        entries.insert(
            execution.id.get(),
            Entry {
                execution,
                manifest,
            },
        );
    }
    Ok(entries)
}

fn mark(db: &Connection) -> Result<[u8; 16]> {
    // A backup taken during dispatch cannot be reconciled by an empty
    // writer survey. A clean original never cancels such a question.
    if !recovery::can_dispatch(db)?
        || db
            .prepare(
                "SELECT 1 FROM bindings WHERE active=1
            UNION ALL SELECT 1 FROM outbox WHERE state IN ('dispatching','uncertain')",
            )?
            .exists([])?
    {
        return Err(StoreError::RecoveryRequired);
    }
    Ok(
        db.query_row("SELECT mark FROM process_lock WHERE singleton=1", [], |r| {
            r.get(0)
        })?,
    )
}

pub(super) fn capture(
    path: &Path,
    lock: &Reservation,
    original: &Connection,
    backup: &Connection,
    previous: History,
) -> Result<RestoreInventory> {
    authority::check_history(original, previous)?;
    if schema::read_version(original, false)? != schema::CURRENT
        || schema::read_version(backup, true)? != schema::CURRENT
    {
        return Err(StoreError::UnsupportedFormat);
    }
    schema::check_objects(original, schema::CURRENT)?;
    file::check_integrity(original)?;
    let saved = mark(backup)?;
    if !shutdown::clean_at_watermark(original)? || mark(original)? != saved {
        return Err(StoreError::RecoveryRequired);
    }
    let earlier = entries(backup)?;
    let all = entries(original)?;
    if earlier
        .iter()
        .any(|(key, entry)| all.get(key) != Some(entry))
    {
        return Err(StoreError::RecoveryRequired);
    }
    let last = all.last_key_value().map_or(0, |(id, _)| *id);
    if !lock.released_original(path, previous, saved, last)? {
        return Err(StoreError::RecoveryRequired);
    }
    let mut generations = BTreeMap::new();
    let mut sessions = Vec::with_capacity(all.len());
    for entry in all.into_values() {
        let task = entry.execution.task;
        let pair = (task, entry.manifest);
        match generations.entry(task.get()) {
            std::collections::btree_map::Entry::Occupied(old) => {
                if old.get() != &pair {
                    return Err(StoreError::Corrupt);
                }
            }
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(pair);
            }
        }
        sessions.push(entry.execution.session);
    }
    let backed_up: BTreeSet<_> = earlier.values().map(|e| e.execution.task.get()).collect();
    let additional = generations
        .values()
        .filter_map(|(task, _)| (!backed_up.contains(&task.get())).then_some(*task))
        .collect();
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|_| StoreError::Configuration)?;
    Ok(RestoreInventory {
        previous,
        watermark: 0,
        sessions,
        containers: generations.into_values().collect(),
        additional,
        nonce,
    })
}
