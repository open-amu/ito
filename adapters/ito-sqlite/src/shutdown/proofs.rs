//! Reconcile the complete managed writer set on the final SQLite writer.
//! The caller retains the physical guards until this transaction finishes.

use crate::{Result, StoreError, checkpoint, control, files, projection};
use ito_domain::{Binding, CheckpointSerial, Creation, Revision};
use ito_ports::{files::Manifest, shutdown::ShutdownProof, store::History};
use rusqlite::Connection;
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

pub(super) fn verify(db: &Connection, history: History, evidence: &[Evidence]) -> Result<()> {
    // Binding IDs are globally unique. Exact cardinality plus membership
    // excludes omissions, substitutions and multiple proofs for one writer.
    let count: usize = db.query_row(
        "SELECT count(*) FROM bindings JOIN file_manifests USING(execution_id) WHERE active=1",
        [],
        |row| row.get(0),
    )?;
    if count != evidence.len() {
        return Err(StoreError::UnmatchedBinding);
    }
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
