//! Repeat every restart check in the exclusive handoff transaction. An
//! older observation cannot substitute for the exact pinned source.

use super::super::{origin, scope};
use crate::{Result, StoreError, commit};
use ito_ports::{
    files::{Manifest, Payload},
    store::{CommitPlan, History, Write},
};
use rusqlite::Connection;

pub(in crate::checkpoint) fn grant(
    db: &Connection,
    history: History,
    plan: &CommitPlan,
    base: &Manifest,
    payloads: &[Payload],
) -> Result<()> {
    let Write::Restart(attempt, serial) = plan.write() else {
        return Err(StoreError::InvalidPlan);
    };
    let task = plan.expected().ok_or(StoreError::InvalidPlan)?;
    if task.execution() != attempt.execution
        && super::next_execution(db, history)? != attempt.execution.id
    {
        return Err(StoreError::StalePlan);
    }
    let (group, sealed) = if scope::awaiting_inheritance(task) {
        scope::waiting(db, history, task)?
    } else {
        let group = scope::for_restart(db, history, task)?;
        let sealed = if task.rechecking() {
            origin::candidates(db, history, task, &group)?
        } else {
            group.load(db, history, task)?
        };
        (group, sealed)
    };
    if base != &group.base || payloads != group.payloads {
        return Err(StoreError::InvalidPlan);
    }
    if sealed.serial() != *serial {
        return Err(StoreError::StalePlan);
    }
    commit::restart(db, plan)
}
