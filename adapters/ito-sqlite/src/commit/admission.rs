//! These checks run on the read snapshot and again under BEGIN IMMEDIATE.

use ito_domain::{ExecutionId, Task, TaskId};
use ito_ports::{
    clock::Clock,
    service::{Command, Receipt, Request, Scope},
    store::{Admission, CommitPlan, Write},
};
use rusqlite::{Connection, OptionalExtension, params};

use super::receipt;
use crate::{Result, StoreError, authority, projection, quota};

pub(super) enum Decision {
    Replay(Receipt),
    Fresh { expires: i64 },
}

pub(super) fn check(db: &Connection, clock: &dyn Clock, request: Request) -> Result<Decision> {
    let scope = request.scope;
    authority::check(db, scope)?;
    if request.window.history != scope.history() {
        return Err(StoreError::WrongEpoch);
    }
    if let Some(receipt) = receipt::lookup(db, scope, request.command.id(), Some(request))? {
        return Ok(Decision::Replay(receipt));
    }
    let now = clock.now();
    if now == 0 {
        return Err(StoreError::Configuration);
    }
    let expires = db
        .query_row(
            "SELECT expires_at FROM request_windows
         WHERE window_id=?1 AND principal_id=?2 AND store_epoch=?3
           AND issued_at <= ?4 AND ?4 < expires_at",
            params![
                request.window.serial,
                scope.principal.get(),
                scope.epoch.get(),
                now
            ],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StoreError::RequestExpired)?;
    if matches!(request.command, Command::Create(_)) {
        quota::check(db, scope.principal)?;
    }
    Ok(Decision::Fresh { expires })
}

pub(super) fn visible(db: &Connection, scope: Scope, task: TaskId) -> Result<Option<Task>> {
    if !authority::owns(db, scope, task)? {
        return Ok(None);
    }
    projection::task(db, task)
}

pub(super) fn prepare(db: &Connection, clock: &dyn Clock, input: Request) -> Result<Admission> {
    if let Decision::Replay(receipt) = check(db, clock, input)? {
        return Ok(Admission::Replay(receipt));
    }
    match input.command {
        Command::Create(command) => {
            let (task, execution) = candidates(db)?;
            let claim = projection::claim(db, command.download.output)?;
            Ok(Admission::Create {
                task,
                execution,
                claim,
            })
        }
        Command::Remove(command) => Ok(Admission::Remove(visible(db, input.scope, command.task)?)),
    }
}

// Tasks and execution histories are never deleted in this format. Concurrent
// readers may propose identical candidates. The commit guard picks one winner.
fn candidates(db: &Connection) -> Result<(TaskId, ExecutionId)> {
    let (task, execution): (i64, i64) = db.query_row(
        "SELECT (SELECT coalesce(max(task_id),0) FROM tasks),
                (SELECT coalesce(max(execution_id),0) FROM executions)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let next = |value: i64| -> Result<u64> {
        Ok(value
            .checked_add(1)
            .ok_or(StoreError::OutOfRange)?
            .try_into()?)
    };
    Ok((
        TaskId::new(next(task)?).ok_or(StoreError::Corrupt)?,
        ExecutionId::new(next(execution)?).ok_or(StoreError::Corrupt)?,
    ))
}

pub(super) fn verify(db: &Connection, input: Request, plan: &CommitPlan) -> Result<()> {
    let next = plan.next();
    let owner = next.execution();
    match (input.command, plan.write()) {
        (Command::Create(c), Write::Create(id))
            if c.request == id && c.download == next.download() =>
        {
            if candidates(db)? != (owner.task, owner.id) {
                return Err(StoreError::StalePlan);
            }
        }
        (Command::Remove(c), Write::Remove(id, _))
            if c.request == id
                && c.task == owner.task
                && plan
                    .expected()
                    .is_some_and(|prior| prior.control_version() == c.expected) =>
        {
            if !authority::owns(db, input.scope, c.task)? {
                return Err(StoreError::Unauthorized);
            }
        }
        _ => return Err(StoreError::InvalidPlan),
    }
    Ok(())
}
