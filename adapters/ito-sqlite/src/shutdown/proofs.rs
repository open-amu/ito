//! Reconcile the complete managed writer set on the final SQLite writer.
//! The caller retains the physical guards until this transaction finishes.

use crate::{Result, StoreError, checkpoint, control, files, projection};
use ito_domain::{Binding, CheckpointSerial, Creation, Revision};
use ito_ports::{
    files::{FileIdentity, Manifest},
    shutdown::ShutdownProof,
    store::History,
};
use rusqlite::{Connection, OptionalExtension};
use std::{collections::BTreeSet, sync::Arc};

pub(super) struct Evidence {
    binding: Binding,
    revision: Revision,
    serial: Option<CheckpointSerial>,
    group: Arc<Manifest>,
}

pub(super) fn collect(history: History, proofs: &[ShutdownProof<'_>]) -> Result<Vec<Evidence>> {
    let mut seen = BTreeSet::new();
    proofs
        .iter()
        .map(|proof| {
            let stopped = proof.stopped();
            if stopped.history != history || !seen.insert(stopped.binding.id.get()) {
                return Err(StoreError::UnmatchedBinding);
            }
            Ok(Evidence {
                binding: stopped.binding,
                revision: proof.revision(),
                serial: proof.serial(),
                group: proof.group().clone(),
            })
        })
        .collect()
}

fn check_count(db: &Connection, provided: usize) -> Result<()> {
    // A lost reply can hide a live writer with no binding row. Even an
    // empty proof set needs this check after the last admission drains.
    if db
        .prepare_cached(
            "SELECT 1 FROM outbox JOIN file_manifests USING(execution_id)
          JOIN executions USING(execution_id)
          WHERE executions.active=1 AND kind='create' AND state IN ('dispatching','uncertain')
            AND NOT EXISTS (SELECT 1 FROM committed_create_exits e
                 WHERE e.execution_id=outbox.execution_id AND e.attempt=outbox.last_attempt)",
        )?
        .exists([])?
    {
        return Err(StoreError::RecoveryRequired);
    }
    // Binding IDs are globally unique. Exact cardinality plus membership
    // excludes omissions, substitutions and multiple proofs for one writer.
    let count: usize = db.query_row(
        "SELECT count(*) FROM bindings JOIN file_manifests USING(execution_id) WHERE active=1",
        [],
        |row| row.get(0),
    )?;
    if count != provided {
        return Err(StoreError::UnmatchedBinding);
    }
    Ok(())
}

pub(super) fn check_writers(db: &Connection, groups: &[(Binding, FileIdentity)]) -> Result<()> {
    check_count(db, groups.len())?;
    let mut lookup = db.prepare_cached(
        "SELECT f.root_token FROM bindings b JOIN executions x USING(execution_id)
           JOIN file_manifests f USING(execution_id)
          WHERE b.binding_id=?1 AND b.execution_id=?2 AND b.attempt=?3 AND x.task_id=?4
            AND x.generation=?5 AND x.instance_id=?6 AND x.instance_epoch=?7
            AND x.active=1 AND b.active=1",
    )?;
    let mut seen = BTreeSet::new();
    for &(binding, root) in groups {
        if !seen.insert(binding.id.get()) {
            return Err(StoreError::UnmatchedBinding);
        }
        let owner = binding.attempt.execution;
        let token: [u8; 16] = lookup
            .query_row(
                [
                    binding.id.get(),
                    owner.id.get(),
                    binding.attempt.number.get(),
                    owner.task.get(),
                    owner.generation.get(),
                    owner.session.instance.get(),
                    owner.session.epoch.get(),
                ],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::UnmatchedBinding)?;
        if token != root.get().to_be_bytes() {
            return Err(StoreError::Unauthorized);
        }
    }
    Ok(())
}

pub(super) fn verify(db: &Connection, history: History, evidence: &[Evidence]) -> Result<()> {
    check_count(db, evidence.len())?;
    for item in evidence {
        let binding = item.binding;
        let owner = binding.attempt.execution;
        let task = projection::task(db, owner.task)?.ok_or(StoreError::UnmatchedBinding)?;
        if task.execution() != owner
            || task.creation() != Creation::Bound(binding.attempt.number, binding.id)
            || task.revision() != item.revision
            || task.is_released()
            || task.is_frozen()
            || task.rechecking()
            || task.checkpoint_serial() != item.serial
            || control::pending(db, history, binding)?.is_some()
            || !db
                .prepare_cached(
                    "SELECT 1 FROM bindings WHERE binding_id=?1 AND execution_id=?2 AND active=1",
                )?
                .exists([binding.id.get(), owner.id.get()])?
        {
            return Err(StoreError::StalePlan);
        }
        files::check_held(db, owner.id, &item.group)?;
        match (task.selection(), item.serial) {
            (None, None) => {}
            (Some(_), Some(serial)) => {
                checkpoint::verify_shutdown(db, history, &task, binding, serial)?
            }
            _ => return Err(StoreError::StalePlan),
        }
    }
    Ok(())
}
