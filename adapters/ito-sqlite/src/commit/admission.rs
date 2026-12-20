//! Check one admission snapshot and then recheck under BEGIN IMMEDIATE.

use ito_domain::{Task, TaskId};
use ito_ports::{
    clock::Clock,
    service::{Command, Receipt, Request, Scope},
    store::{Admission, Claim, CommitPlan, Write},
};
use rusqlite::Connection;

use super::{allocation, receipt, window};
use crate::{Result, StoreError, authority, projection, quota};

pub(super) enum Decision {
    Replay(Receipt),
    Fresh(window::Valid),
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
    let window = window::check(db, clock, request)?;
    if matches!(request.command, Command::Create(_)) {
        quota::check_claim(db, scope.principal)?;
    }
    Ok(Decision::Fresh(window))
}

pub(super) fn visible(db: &Connection, scope: Scope, task: TaskId) -> Result<Option<Task>> {
    if !authority::owns(db, scope, task)? {
        return Ok(None);
    }
    projection::task(db, task)
}

pub(super) fn prepare(db: &Connection, clock: &dyn Clock, input: Request) -> Result<Admission> {
    let window = match check(db, clock, input)? {
        Decision::Replay(receipt) => return Ok(Admission::Replay(receipt)),
        Decision::Fresh(window) => window,
    };
    match input.command {
        Command::Create(command) => {
            let output = command.download.output;
            let claim = projection::claim(db, output)?;
            // Return only the occupied output, never another principal's
            // execution or a speculative identity for a rejected create.
            if let Claim::Held { .. } = claim {
                return Ok(Admission::Occupied(output));
            }
            let (task, execution) = allocation::reserve(db, input, output, window)?;
            Ok(Admission::Create {
                task,
                execution,
                claim,
            })
        }
        Command::Remove(command) => Ok(Admission::Remove(visible(db, input.scope, command.task)?)),
    }
}

pub(super) fn verify(db: &Connection, input: Request, plan: &CommitPlan) -> Result<()> {
    let next = plan.next();
    let owner = next.execution();
    match (input.command, plan.write()) {
        (Command::Create(c), Write::Create(id))
            if c.request == *id && c.download == next.download() =>
        {
            allocation::consume(db, input, next)?;
        }
        (Command::Remove(c), Write::Remove(id, _))
            if c.request == *id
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
