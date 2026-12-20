//! Transactional acceptance and projection changes. User command planning stays outside the writer.

mod admission;
mod allocation;
mod checked;
mod event;
mod host;
mod receipt;
mod window;

use std::sync::Arc;

use ito_domain::{RequestId, Task, TaskId};
use ito_ports::{
    acceptance::{AcceptanceStore, Admission, Command, Receipt, Request, Scope},
    clock::Clock,
    files::{FileIdentity, Manifest, Target},
    store::{CommitPlan, StoreFailure, Write, WriteAuthority},
};
use rusqlite::Connection;

use crate::{Result, SqliteStore, StoreError, authority, files};

pub(crate) use checked::CheckedWrite;
pub(crate) use host::{control_reply, release, release_with_files, restore_hold, restore_verified};

impl AcceptanceStore for SqliteStore {
    fn prepare(&self, request: Request) -> std::result::Result<Admission, StoreFailure> {
        match request.command {
            Command::Create(_) => {
                // Only the writer reserves identifiers. No read snapshot or
                // transaction survives the return to the planner.
                let clock = Arc::clone(&self.clock);
                self.writer
                    .transact(move |db| prepare_create(db, clock.as_ref(), request, None, &[]))
            }
            Command::Pause(_) | Command::Resume(_) | Command::Remove(_) => {
                self.read(|db| admission::prepare(db, self.clock.as_ref(), request))
            }
        }
        .map_err(Into::into)
    }

    fn commit(
        &self,
        request: Request,
        plan: CommitPlan,
    ) -> std::result::Result<Receipt, StoreFailure> {
        let clock = Arc::clone(&self.clock);
        let urgent = match request.command {
            Command::Remove(_) => true,
            Command::Create(_) | Command::Pause(_) | Command::Resume(_) => false,
        };
        self.writer
            .submit(urgent, move |db| accept(db, clock.as_ref(), request, &plan))
            .map_err(Into::into)
    }

    fn receipt(
        &self,
        scope: Scope,
        request: RequestId,
    ) -> std::result::Result<Option<Receipt>, StoreFailure> {
        self.read(|db| {
            authority::check(db, scope)?;
            receipt::lookup(db, scope, request, None)
        })
        .map_err(Into::into)
    }

    fn task(&self, scope: Scope, task: TaskId) -> std::result::Result<Option<Task>, StoreFailure> {
        self.read(|db| {
            authority::check(db, scope)?;
            admission::visible(db, scope, task)
        })
        .map_err(Into::into)
    }
}

pub(crate) fn prepare_create(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    root: Option<FileIdentity>,
    targets: &[Target],
) -> Result<Admission> {
    let admission = admission::prepare(db, clock, request)?;
    if let Admission::Replay(receipt) = admission {
        files::check_replay(db, receipt.task, root, targets.iter())?;
    }
    Ok(admission)
}

fn accept(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    plan: &CommitPlan,
) -> Result<Receipt> {
    accept_with_files(db, clock, request, plan, None)
}

pub(crate) fn accept_with_files(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    plan: &CommitPlan,
    manifest: Option<&Manifest>,
) -> Result<Receipt> {
    let expires = match admission::check(db, clock, request)? {
        admission::Decision::Replay(receipt) => {
            if matches!(request.command, Command::Create(_)) {
                let targets = manifest
                    .into_iter()
                    .flat_map(|group| group.artifacts.iter().map(|file| &file.target));
                files::check_replay(db, receipt.task, manifest.map(|group| group.root), targets)?;
            }
            return Ok(receipt);
        }
        admission::Decision::Fresh(window) => window.expires,
    };
    let write = CheckedWrite::new(plan, WriteAuthority::Acceptance)?;
    admission::verify(db, request, plan)?;
    let seq = write.apply(db)?;
    if let Some(group) = manifest {
        files::insert(db, plan.next().execution().id, group)?;
    }
    let receipt = receipt::save(db, request, plan.next(), seq, expires)?;
    event::append(db, plan, seq)?;
    Ok(receipt)
}

/// An inventory ticket can corroborate evidence about an existing call. It never
/// authorizes a new delivery or a change to user intent.
pub(super) fn transition(
    db: &Connection,
    plan: &CommitPlan,
    ticket: Option<crate::InventoryTicket>,
) -> Result<()> {
    let write = match ticket {
        Some(ticket) => {
            let write = CheckedWrite::new(plan, WriteAuthority::Inventory)?;
            ticket.validate(db, plan)?;
            write
        }
        None => CheckedWrite::new(plan, WriteAuthority::Delivery)?,
    };
    if matches!(plan.write(), Write::Dispatch(_)) && files::managed(db, plan.next().execution().id)?
    {
        return Err(StoreError::InvalidPlan);
    }
    write.record(db)
}

pub(crate) fn dispatch_files(
    db: &Connection,
    plan: &CommitPlan,
    manifest: &Manifest,
) -> Result<()> {
    if !matches!(plan.write(), Write::Dispatch(_)) {
        return Err(StoreError::InvalidPlan);
    }
    let write = CheckedWrite::new(plan, WriteAuthority::Delivery)?;
    files::check_held(db, plan.next().execution().id, manifest)?;
    write.record(db)
}

#[cfg(test)]
mod tests;
