//! Keep file reservations and replay inputs attached to the right command.
//! An existing receipt never authorizes substituting another selection.

use ito_ports::{
    acceptance::{Admission, Command, Receipt, Request},
    clock::Clock,
    files::{FileIdentity, Manifest, Payload, SelectionInput, Target},
    store::{CommitPlan, Write, WriteAuthority},
};
use rusqlite::Connection;

use super::{CheckedWrite, admission, event, receipt};
use crate::{Result, StoreError, files, selection};

pub(crate) fn prepare_create(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    root: Option<FileIdentity>,
    targets: &[Target],
) -> Result<Admission> {
    if !matches!(request.command, Command::Create(_)) {
        return Err(StoreError::InvalidPlan);
    }
    let admission = admission::prepare(db, clock, request)?;
    if let Admission::Replay(receipt) = admission {
        files::check_replay(db, receipt.task, root, targets.iter())?;
    }
    Ok(admission)
}

pub(crate) fn prepare_selection(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    input: &SelectionInput,
) -> Result<Admission> {
    if !matches!(request.command, Command::Select(_)) {
        return Err(StoreError::InvalidPlan);
    }
    let admission = admission::prepare(db, clock, request)?;
    if let Admission::Replay(receipt) = admission {
        selection::check_replay(db, receipt, input)?;
    }
    Ok(admission)
}

enum Input<'a> {
    Create(Option<&'a Manifest>),
    Selection(&'a SelectionInput, &'a [Payload]),
    Intent,
}

pub(crate) fn accept_with_files(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    plan: &CommitPlan,
    manifest: Option<&Manifest>,
) -> Result<Receipt> {
    let input = match request.command {
        Command::Create(_) => Input::Create(manifest),
        Command::Pause(_) | Command::Resume(_) | Command::Remove(_) if manifest.is_none() => {
            Input::Intent
        }
        _ => return Err(StoreError::InvalidPlan),
    };
    commit(db, clock, request, plan, input)
}

pub(crate) fn accept_selection(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    plan: &CommitPlan,
    input: &SelectionInput,
    payloads: &[Payload],
) -> Result<Receipt> {
    if !matches!(request.command, Command::Select(_)) {
        return Err(StoreError::InvalidPlan);
    }
    commit(db, clock, request, plan, Input::Selection(input, payloads))
}

fn commit(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    plan: &CommitPlan,
    input: Input<'_>,
) -> Result<Receipt> {
    let expires = match admission::check(db, clock, request)? {
        admission::Decision::Replay(receipt) => {
            match input {
                Input::Create(manifest) => {
                    let targets = manifest
                        .into_iter()
                        .flat_map(|group| group.artifacts.iter().map(|file| &file.target));
                    files::check_replay(
                        db,
                        receipt.task,
                        manifest.map(|group| group.root),
                        targets,
                    )?;
                }
                Input::Selection(attached, _) => selection::check_replay(db, receipt, attached)?,
                Input::Intent => {}
            }
            return Ok(receipt);
        }
        admission::Decision::Fresh(window) => window.expires,
    };
    let write = CheckedWrite::new(plan, WriteAuthority::Acceptance)?;
    admission::verify(db, request, plan)?;
    if let Input::Selection(input, _) = input
        && !matches!(plan.write(), Write::Select(_, choice) if choice == input.choice())
    {
        return Err(StoreError::InvalidPlan);
    }
    let seq = write.apply(db)?;
    let receipt = receipt::save(db, request, plan.next(), seq, expires)?;
    match input {
        Input::Create(Some(group)) => files::insert(db, plan.next().execution().id, group)?,
        Input::Selection(input, payloads) => {
            selection::persist(db, request.scope.history(), plan, input, payloads, receipt)?
        }
        Input::Create(None) | Input::Intent => {}
    }
    event::append(db, plan, seq)?;
    Ok(receipt)
}

#[cfg(test)]
mod tests;
