//! Keep file reservations and replay inputs attached to the right command.
//! An existing receipt never authorizes substituting another selection.

mod settings;
mod trackers;
pub(crate) use trackers::{accept_trackers, prepare_trackers};

use ito_ports::{
    acceptance::{Admission, Command, Receipt, Request},
    clock::Clock,
    files::{FileIdentity, Manifest, Payload, SelectionInput, Target},
    sources::{ContentId, SealedSources},
    store::{CommitPlan, Write, WriteAuthority},
};
use rusqlite::Connection;

use super::{CheckedWrite, add, admission, event, receipt};
use crate::{
    Result, StoreError, deletion, files, selection,
    sources::{self, SourceMode, metainfo},
};

pub(crate) fn prepare_create(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    root: Option<FileIdentity>,
    targets: &[Target],
    mode: SourceMode,
    content_id: Option<ContentId>,
) -> Result<Admission> {
    if !matches!(request.command, Command::Create(_)) {
        return Err(StoreError::InvalidPlan);
    }
    let admission = admission::prepare(db, clock, request)?;
    if let Admission::Replay(receipt) = admission {
        if add::contains(db, receipt)? {
            return Err(StoreError::RequestConflict);
        }
        files::check_replay(db, receipt.task, root, targets.iter())?;
        sources::check_mode(db, receipt.task, mode)?;
        if root.is_some() {
            metainfo::check_replay(db, receipt.task, content_id)?;
        }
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

pub(crate) struct ManagedFiles<'a> {
    pub(crate) payloads: Option<&'a [Payload]>,
    pub(crate) manifest: &'a Manifest,
    pub(crate) sources: Option<&'a SealedSources>,
    pub(crate) metainfo: Option<&'a metainfo::Record>,
}

enum Input<'a> {
    Create(Option<ManagedFiles<'a>>),
    Selection(&'a SelectionInput, &'a [Payload]),
    Deletion(deletion::Consent),
    Trackers(Option<&'a SealedSources>),
    Intent,
}

pub(crate) fn accept_with_files(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    plan: &CommitPlan,
    files: Option<ManagedFiles<'_>>,
) -> Result<Receipt> {
    let input = match request.command {
        Command::Create(_) => {
            let attached = files.as_ref().and_then(|group| group.payloads);
            match (plan.write(), attached) {
                (Write::Create(_, Some(initial)), Some(_))
                    if files
                        .as_ref()
                        .and_then(|group| group.metainfo)
                        .is_some_and(|record| record.matches(&initial.metainfo)) => {}
                (Write::Create(_, None), None) => {}
                _ => return Err(StoreError::InvalidPlan),
            }
            Input::Create(files)
        }
        Command::Pause(_)
        | Command::ConfigureTask(_)
        | Command::Recheck(_)
        | Command::Resume(_)
        | Command::Remove(_)
            if files.is_none() && !request.command.requires_attachment() =>
        {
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

pub(crate) fn accept_deletion(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    plan: &CommitPlan,
    files: deletion::Consent,
) -> Result<Receipt> {
    if !matches!(request.command, Command::Remove(_)) || !matches!(plan.write(), Write::Remove(..))
    {
        return Err(StoreError::InvalidPlan);
    }
    commit(db, clock, request, plan, Input::Deletion(files))
}

fn commit(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    plan: &CommitPlan,
    input: Input<'_>,
) -> Result<Receipt> {
    let deleting = matches!(input, Input::Deletion(_));
    let expires = match admission::check(db, clock, request.clone(), deleting)? {
        admission::Decision::Replay(receipt) => {
            match input {
                Input::Create(group) => {
                    if let Write::Create(_, Some(initial)) = plan.write() {
                        let record = group
                            .as_ref()
                            .and_then(|files| files.metainfo)
                            .ok_or(StoreError::InvalidPlan)?;
                        add::replay(db, request, initial, receipt, record)?;
                    } else if add::contains(db, receipt)? {
                        return Err(StoreError::RequestConflict);
                    }
                    let manifest = group.as_ref().map(|files| files.manifest);
                    let artifacts = manifest.map_or(&[][..], |group| group.artifacts.as_slice());
                    files::check_replay(
                        db,
                        receipt.task,
                        manifest.map(|group| group.root),
                        artifacts.iter().map(|file| &file.target),
                    )?;
                    if let Some(files) = &group {
                        let content_id = files.metainfo.map(metainfo::Record::content_id);
                        metainfo::check_replay(db, receipt.task, content_id)?;
                    }
                    sources::check_replay(db, receipt.task, group.and_then(|files| files.sources))?;
                }
                Input::Selection(attached, _) => selection::check_replay(db, receipt, attached)?,
                Input::Deletion(files) => {
                    admission::verify(db, request.clone(), plan)?;
                    deletion::replay(db, request.scope, receipt, files)?;
                }
                Input::Trackers(_) => admission::verify(db, request, plan)?,
                Input::Intent => {}
            }
            return Ok(receipt);
        }
        admission::Decision::Fresh(window) => window.expires,
    };
    let write = CheckedWrite::new(plan, WriteAuthority::Acceptance)?;
    admission::verify(db, request.clone(), plan)?;
    if let Input::Selection(input, _) = input
        && !matches!(plan.write(), Write::Select(_, choice) if choice == input.choice())
    {
        return Err(StoreError::InvalidPlan);
    }
    if let Input::Deletion(files) = input {
        deletion::check(db, request.scope, plan, files)?;
    }
    let seq = write.apply(db)?;
    let receipt = receipt::save(db, request.clone(), plan.next(), seq, expires, deleting)?;
    match input {
        Input::Create(Some(group)) => {
            if let Some(set) = group.sources {
                sources::insert(db, request.scope.profile, plan.next(), set)?;
            }
            files::insert(db, plan.next().execution().id, group.manifest)?;
            metainfo::insert(db, receipt.task, group.metainfo)?;
            if let Write::Create(_, Some(initial)) = plan.write() {
                add::insert(db, request.clone(), initial, receipt)?;
                selection::persist(
                    db,
                    request.scope.history(),
                    plan,
                    &initial.input,
                    group.payloads.ok_or(StoreError::InvalidPlan)?,
                    receipt,
                )?;
            }
        }
        Input::Selection(input, payloads) => {
            selection::persist(db, request.scope.history(), plan, input, payloads, receipt)?
        }
        Input::Deletion(files) => deletion::insert(db, request.scope, receipt, plan.next(), files)?,
        Input::Intent if matches!(plan.write(), Write::Remove(..)) => deletion::insert(
            db,
            request.scope,
            receipt,
            plan.next(),
            deletion::Consent::default(),
        )?,
        Input::Intent if matches!(plan.write(), Write::Recheck(_)) => {
            let task = plan.next();
            if task.selection().is_none() && selection::displaced_choice(db, task)?.is_none() {
                return Err(StoreError::InvalidPlan);
            }
            if db.execute(
                "INSERT INTO recheck_requests(task_id,control_version,operation_id,execution_id)
                 VALUES(?1,?2,?3,?4)",
                rusqlite::params![
                    receipt.task.get(),
                    receipt.control_version.get(),
                    receipt.operation.get(),
                    task.execution().id.get()
                ],
            )? != 1
            {
                return Err(StoreError::Corrupt);
            }
        }
        Input::Intent if matches!(plan.write(), Write::ConfigureTask(..)) => {
            settings::persist(db, request.scope, receipt, plan)?;
        }
        Input::Trackers(batch) => {
            settings::persist(db, request.scope, receipt, plan)?;
            sources::edit_trackers(db, request.scope, receipt, batch)?;
        }
        Input::Intent | Input::Create(None) => {}
    }
    event::append(db, plan, seq)?;
    Ok(receipt)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::bound_task;
