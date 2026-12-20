//! Preserve a separate observation for each verified writer. A restore
//! survey replaces the whole inherited set in the hold-clearing transaction.

use ito_domain::{Attempt, Binding, BindingId, CreateAttempt, Execution, Task};
use ito_ports::store::Write;
use rusqlite::{Connection, params};

use super::{decode, required};
use crate::{Result, StoreError};

pub(super) fn read(db: &Connection, execution: Execution) -> Result<Vec<Binding>> {
    let mut query = db.prepare_cached(
        "SELECT attempt, binding_id FROM bindings WHERE execution_id=?1 AND paused=1",
    )?;
    let mut rows = query.query([execution.id.get()])?;
    let mut paused = Vec::new();
    while let Some(row) = rows.next()? {
        paused.push(Binding {
            attempt: CreateAttempt {
                execution,
                number: decode(row.get(0)?, Attempt::new)?,
            },
            id: decode(row.get(1)?, BindingId::new)?,
        });
    }
    Ok(paused)
}

pub(super) fn apply(db: &Connection, write: &Write, task: &Task) -> Result<()> {
    match write {
        Write::ObservedPause(binding, paused) => save(db, *binding, *paused),
        Write::RestoreVerified => {
            for binding in task.writers().bindings() {
                save(
                    db,
                    binding,
                    task.writers()
                        .binding_paused(binding)
                        .ok_or(StoreError::Corrupt)?,
                )?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn save(db: &Connection, binding: Binding, paused: bool) -> Result<()> {
    let attempt = binding.attempt;
    required(
        db.prepare_cached(
            "UPDATE bindings SET paused=?4 WHERE execution_id=?1 AND attempt=?2 AND binding_id=?3",
        )?
        .execute(params![
            attempt.execution.id.get(),
            attempt.number.get(),
            binding.id.get(),
            paused
        ])?,
    )
}
