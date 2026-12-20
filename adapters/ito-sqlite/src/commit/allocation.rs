//! The first execution and task use the same serial in separate typed
//! namespaces. Allocation is serialized independently of command acceptance.

use ito_domain::{ExecutionId, TaskId};
use ito_ports::service::Request;
use rusqlite::{Connection, OptionalExtension, params};

use super::window;
use crate::{Result, StoreError};

pub(super) fn reserve(
    db: &Connection,
    request: Request,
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
    let principal = request.scope.principal.get();
    let key = request.command.id().get();
    let pending: Option<u64> = db
        .query_row(
            "SELECT identity FROM identity_reservations
             WHERE principal_id=?1 AND request_id=?2 AND window_id=?3",
            params![principal, key, request.window.serial],
            |row| row.get(0),
        )
        .optional()?;
    let identity = match pending {
        Some(id) => id,
        None => {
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
                "INSERT INTO identity_reservations(principal_id,request_id,identity,expires_at,window_id)
                 VALUES (?1,?2,?3,?4,?5)",
                params![principal, key, id, window.expires, request.window.serial],
            )?;
            if inserted != 1 {
                return Err(StoreError::Corrupt);
            }
            id
        }
    };
    Ok((
        TaskId::new(identity).ok_or(StoreError::Corrupt)?,
        ExecutionId::new(identity).ok_or(StoreError::Corrupt)?,
    ))
}

// Consume only this principal's exact reservation. Transaction rollback restores
// it, so a lost plan can be recomputed without ever issuing the ID twice.
pub(super) fn consume(
    db: &Connection,
    request: Request,
    task: TaskId,
    execution: ExecutionId,
) -> Result<()> {
    if task.get() != execution.get() || task.get() >> 32 != request.scope.epoch.get() {
        return Err(StoreError::InvalidPlan);
    }
    let changed = db.execute(
        "DELETE FROM identity_reservations
         WHERE principal_id=?1 AND request_id=?2 AND identity=?3 AND window_id=?4",
        params![
            request.scope.principal.get(),
            request.command.id().get(),
            task.get(),
            request.window.serial
        ],
    )?;
    if changed != 1 {
        return Err(StoreError::InvalidPlan);
    }
    Ok(())
}
