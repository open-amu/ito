//! The first execution and task use the same serial in separate typed
//! namespaces. Allocation is serialized independently of command acceptance.

use ito_domain::{ExecutionId, OutputId, Task, TaskId};
use ito_ports::acceptance::Request;
use rusqlite::{Connection, OptionalExtension, params};

use super::window;
use crate::{Result, StoreError, quota};

pub(super) fn reserve(
    db: &Connection,
    request: Request,
    output: OutputId,
    window: window::Valid,
) -> Result<(TaskId, ExecutionId)> {
    // Bound cleanup per write. An abandoned or rejected plan must not keep
    // a reservation forever. Its serial is never returned to the sequence.
    db.execute(
        "DELETE FROM identity_reservations WHERE rowid IN (
           SELECT rowid FROM identity_reservations WHERE expires_at<=?1 ORDER BY expires_at LIMIT 16
         )",
        [window.now],
    )?;
    let identity = match existing(db, request.clone(), output)? {
        Some(id) => id,
        None => {
            quota::check_reservation(db, request.scope.principal, window.now)?;
            allocate(db, request, output, window.expires)?
        }
    };
    Ok((
        TaskId::new(identity).ok_or(StoreError::Corrupt)?,
        ExecutionId::new(identity).ok_or(StoreError::Corrupt)?,
    ))
}

fn existing(db: &Connection, request: Request, output: OutputId) -> Result<Option<u64>> {
    let row: Option<(u64, Option<u64>)> = db
        .query_row(
            "SELECT identity, output_id FROM identity_reservations
             WHERE principal_id=?1 AND request_id=?2 AND window_id=?3",
            params![
                request.scope.principal.get(),
                request.command.id().get(),
                request.window.serial
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((id, original)) = row else {
        return Ok(None);
    };
    match original {
        Some(key) if key != output.get() => return Err(StoreError::RequestConflict),
        Some(_) => {}
        None => {
            // An inherited v3 reservation did not record its intended output.
            let changed = db.execute(
                "UPDATE identity_reservations SET output_id=?1 WHERE identity=?2 AND output_id IS NULL",
                [output.get(), id],
            )?;
            if changed != 1 {
                return Err(StoreError::Corrupt);
            }
        }
    }
    Ok(Some(id))
}

fn allocate(db: &Connection, request: Request, output: OutputId, expires: i64) -> Result<u64> {
    let id: u64 = db
        .query_row(
            "UPDATE identity_sequence SET serial=serial+1
             WHERE singleton=1 AND store_epoch=?1 AND serial<4294967295
             RETURNING (store_epoch << 32) | serial",
            [request.scope.epoch.get()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(StoreError::OutOfRange)?;
    let inserted = db.execute(
        "INSERT INTO identity_reservations(principal_id,request_id,identity,expires_at,window_id,output_id)
         VALUES (?1,?2,?3,?4,?5,?6)",
        params![
            request.scope.principal.get(),
            request.command.id().get(),
            id,
            expires,
            request.window.serial,
            output.get()
        ],
    )?;
    if inserted != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(id)
}

// A winning create consumes its own reservation and retires every losing
// plan for the same output. A rollback restores all of them together.
pub(super) fn consume(db: &Connection, request: Request, next: &Task) -> Result<()> {
    let owner = next.execution();
    let id = owner.task.get();
    if id != owner.id.get() || id >> 32 != request.scope.epoch.get() {
        return Err(StoreError::InvalidPlan);
    }
    let output = next.download().output.get();
    let changed = db.execute(
        "DELETE FROM identity_reservations
         WHERE principal_id=?1 AND request_id=?2 AND identity=?3 AND window_id=?4
           AND (output_id=?5 OR output_id IS NULL)",
        params![
            request.scope.principal.get(),
            request.command.id().get(),
            id,
            request.window.serial,
            output
        ],
    )?;
    if changed != 1 {
        // A competing claim invalidates this snapshot even if its
        // reservation was already retired by the winning transaction.
        if db
            .prepare_cached("SELECT 1 FROM claims WHERE output_id=?1")?
            .exists([output])?
        {
            return Err(StoreError::StalePlan);
        }
        return Err(StoreError::InvalidPlan);
    }
    db.execute(
        "DELETE FROM identity_reservations WHERE output_id=?1",
        [output],
    )?;
    // As with the winning row, a silently skipped delete is not success.
    if db
        .prepare_cached("SELECT 1 FROM identity_reservations WHERE output_id=?1")?
        .exists([output])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
