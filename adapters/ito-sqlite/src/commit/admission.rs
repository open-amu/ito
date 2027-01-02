//! Check one admission snapshot and then recheck under BEGIN IMMEDIATE.

use ito_domain::{Task, TaskId};
use ito_ports::{
    acceptance::{Admission, Command, Receipt, Request, Scope},
    clock::Clock,
    store::{Claim, CommitPlan, Write},
};
use rusqlite::Connection;

use super::{allocation, receipt, window};
use crate::{Result, StoreError, authority, projection, quota};

pub(super) enum Decision {
    Replay(Receipt),
    Fresh(window::Valid),
}

pub(super) fn check(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    deleting: bool,
) -> Result<Decision> {
    let scope = request.scope;
    authority::check(db, scope)?;
    if deleting {
        let Command::Remove(command) = request.command else {
            return Err(StoreError::InvalidPlan);
        };
        if !authority::owns(db, scope, command.task)? {
            return Err(StoreError::Unauthorized);
        }
    }
    if request.window.history != scope.history() {
        return Err(StoreError::WrongEpoch);
    }
    if let Some(receipt) = receipt::lookup(
        db,
        scope,
        request.command.id(),
        Some((request.clone(), deleting)),
    )? {
        return Ok(Decision::Replay(receipt));
    }
    let window = window::check(db, clock, request.clone())?;
    match request.command {
        Command::Create(_) => quota::check_claim(db, scope.principal)?,
        Command::Pause(_)
        | Command::ConfigureTask(_)
        | Command::Recheck(_)
        | Command::Resume(_)
        | Command::Remove(_)
        | Command::Select(_) => {}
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
    let window = match check(db, clock, input.clone(), false)? {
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
        Command::ConfigureTask(c) => Ok(Admission::Intent(visible(db, input.scope, c.task)?)),
        Command::Recheck(c) => Ok(Admission::Intent(visible(db, input.scope, c.task)?)),
        Command::Pause(c) => Ok(Admission::Intent(visible(db, input.scope, c.task)?)),
        Command::Resume(c) => Ok(Admission::Intent(visible(db, input.scope, c.task)?)),
        Command::Select(c) => Ok(Admission::Intent(visible(db, input.scope, c.task)?)),
        Command::Remove(c) => Ok(Admission::Remove(visible(db, input.scope, c.task)?)),
    }
}

pub(super) fn verify(db: &Connection, input: Request, plan: &CommitPlan) -> Result<()> {
    let next = plan.next();
    let (target, version, request) = match (input.command.clone(), plan.write()) {
        (Command::Create(c), Write::Create(id, _))
            if c.request == *id && c.download == next.download() =>
        {
            return allocation::consume(db, input, next);
        }
        (Command::ConfigureTask(c), Write::ConfigureTask(id, setting))
            if c.setting == *setting && setting.check(c.task).is_ok() =>
        {
            (c.task, c.expected, *id)
        }
        (Command::Recheck(c), Write::Recheck(request)) => (c.task, c.expected, *request),
        (Command::Pause(c), Write::Pause(id)) => (c.task, c.expected, *id),
        (Command::Resume(c), Write::Resume(id)) => (c.task, c.expected, *id),
        (Command::Select(c), Write::Select(id, _)) => (c.task, c.expected, *id),
        (Command::Remove(c), Write::Remove(id, _)) => (c.task, c.expected, *id),
        _ => return Err(StoreError::InvalidPlan),
    };
    if request != input.command.id()
        || target != next.execution().task
        || plan
            .expected()
            .is_none_or(|prior| prior.control_version() != version)
    {
        return Err(StoreError::InvalidPlan);
    }
    if !authority::owns(db, input.scope, target)? {
        return Err(StoreError::Unauthorized);
    }
    Ok(())
}
