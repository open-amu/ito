//! Map an already checked plan to durable facts in the caller's write transaction.

mod apply;
pub(crate) mod completion;
mod evidence;
mod history;
mod inventory;
mod pause;
pub(crate) mod queue;
mod read;
pub(crate) mod settings;
mod update;

use ito_domain::{Desired, Task};
use ito_ports::store::CommitPlan;
use rusqlite::{Connection, params};

use crate::{Result, StoreError, commit::CheckedWrite};

pub use inventory::InventoryTicket;
pub(crate) use inventory::{
    claim_inventory, pending_inventory, recover_inventory, resume_inventory, suspend_inventory,
};
pub(crate) use read::{claim, execution, task};
pub(crate) use update::Change;

pub(crate) fn apply(db: &Connection, write: &CheckedWrite<'_>, sequence: i64) -> Result<()> {
    apply_plan(db, write.plan(), sequence)
}

fn apply_plan(db: &Connection, plan: &CommitPlan, sequence: i64) -> Result<()> {
    let next = plan.next();
    let Some(previous) = plan.expected() else {
        return create(db, next, sequence);
    };
    let write = plan.write();
    if previous.is_released() {
        // A verified writer contradicted a release. Close dispatch before
        // exposing the conflict, without touching any replacement claim.
        required(db.execute(
            "UPDATE recovery_barrier SET verified=0 WHERE singleton=1",
            [],
        )?)?;
    }
    let change = Change::for_write(write);
    change.persist(db, previous, next, sequence)?;
    apply::effects(db, previous, next, write, sequence)?;
    completion::persist(db, previous, next)?;
    inventory::register(db, plan, change == Change::RenewInventory)?;
    for target in plan.stop_targets() {
        // A previously dispatched or confirmed stop must retain its progress.
        let key = [number(next.execution().id.get())?, number(target.get())?];
        let inserted = db.execute(
            "INSERT INTO outbox (execution_id, kind, state, binding_id)
             VALUES (?1, 'stop', 'ready', ?2)
             ON CONFLICT (execution_id, binding_id) WHERE kind='stop' DO NOTHING",
            key,
        )?;
        if inserted == 0
            && !db
                .prepare_cached(
                    "SELECT 1 FROM outbox WHERE execution_id=?1 AND binding_id=?2 AND kind='stop'",
                )?
                .exists(key)?
        {
            return Err(StoreError::Corrupt);
        }
    }
    Ok(())
}

fn create(db: &Connection, task: &Task, sequence: i64) -> Result<()> {
    let owner = task.execution();
    let task_id = number(owner.task.get())?;
    let execution = number(owner.id.get())?;
    let output = number(task.download().output.get())?;
    let desired = match task.desired() {
        Desired::Run => "run",
        Desired::Paused => "paused",
        Desired::Removed => return Err(StoreError::InvalidPlan),
    };
    required(db.execute(
        "INSERT INTO tasks (task_id, source_id, output_id, desired, control_version, revision, updated_seq)
         VALUES (?1, ?2, ?3, ?4, 1, 1, ?5)",
        params![task_id, number(task.download().source.get())?, output, desired, sequence],
    )?)?;
    required(db.execute(
        "INSERT INTO executions (execution_id, task_id, generation, instance_id, instance_epoch, active)
         VALUES (?1, ?2, ?3, ?4, ?5, 1)",
        params![execution, task_id, number(owner.generation.get())?,
                number(owner.session.instance.get())?, number(owner.session.epoch.get())?],
    )?)?;
    required(db.execute(
        "INSERT INTO claims (output_id, task_id, execution_id) VALUES (?1, ?2, ?3)",
        params![output, task_id, execution],
    )?)?;
    required(db.execute(
        "INSERT INTO outbox (execution_id, kind, state) VALUES (?1, 'create', 'ready')",
        [execution],
    )?)
}

fn number(value: u64) -> Result<i64> {
    Ok(value.try_into()?)
}

fn decode<T>(value: i64, make: fn(u64) -> Option<T>) -> Result<T> {
    u64::try_from(value)
        .ok()
        .and_then(make)
        .ok_or(StoreError::Corrupt)
}

// A trigger may suppress a statement without returning an SQLite error.
fn required(changed: usize) -> Result<()> {
    if changed == 1 {
        Ok(())
    } else {
        Err(StoreError::Corrupt)
    }
}

fn one(changed: usize) -> Result<()> {
    match changed {
        1 => Ok(()),
        0 => Err(StoreError::StalePlan),
        _ => Err(StoreError::Corrupt),
    }
}

#[cfg(test)]
mod tests;
