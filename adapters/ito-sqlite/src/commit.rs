//! Transactional acceptance and projection changes. User command planning stays outside the writer.

mod acceptance;
mod add;
#[cfg(test)]
pub(crate) use acceptance::bound_task;
mod admission;
mod allocation;
mod checked;
mod event;
mod host;
pub(crate) mod invalidation;
mod receipt;
mod recheck;
pub(crate) use recheck::finish_recheck;
mod window;

use std::sync::Arc;

use ito_domain::{RequestId, Task, TaskId};
use ito_ports::{
    acceptance::{AcceptanceStore, Admission, Command, Receipt, Request, Scope},
    clock::Clock,
    files::Manifest,
    sources::ContentId,
    store::{CommitPlan, StoreFailure, Write, WriteAuthority},
};
use rusqlite::Connection;

use crate::{Result, SqliteStore, StoreError, authority, files, sources::SourceMode};

pub(crate) use acceptance::{
    ManagedFiles, accept_deletion, accept_selection, accept_trackers, accept_with_files,
    prepare_create, prepare_selection, prepare_trackers,
};
pub(crate) use checked::CheckedWrite;
pub(crate) use host::{
    checkpoint, control_reply, release, release_retired, release_with_files, restart, restore_hold,
    restore_verified, retire, selection_not_applied, selection_reply, selection_unpinned, sharing,
};

impl AcceptanceStore for SqliteStore {
    fn prepare(&self, request: Request) -> std::result::Result<Admission, StoreFailure> {
        if request.command.requires_attachment() {
            return Err(StoreFailure::InvalidPlan);
        }
        match request.command {
            Command::Create(_) => {
                // Only the writer reserves identifiers. No read snapshot or
                // transaction survives the return to the planner.
                let clock = Arc::clone(&self.clock);
                self.writer.transact(move |db| {
                    prepare_create(
                        db,
                        clock.as_ref(),
                        request,
                        None,
                        &[],
                        SourceMode::Plain,
                        None,
                    )
                })
            }
            Command::Pause(_)
            | Command::ConfigureTask(_)
            | Command::Recheck(_)
            | Command::Resume(_)
            | Command::Remove(_) => {
                self.read(|db| admission::prepare(db, self.clock.as_ref(), request))
            }
            Command::Select(_) => return Err(StoreFailure::InvalidPlan),
        }
        .map_err(Into::into)
    }

    fn commit(
        &self,
        request: Request,
        plan: CommitPlan,
    ) -> std::result::Result<Receipt, StoreFailure> {
        let clock = Arc::clone(&self.clock);
        if request.command.requires_attachment() {
            return Err(StoreFailure::InvalidPlan);
        }
        let urgent = match request.command {
            Command::Remove(_) => true,
            Command::Create(_)
            | Command::Pause(_)
            | Command::ConfigureTask(_)
            | Command::Recheck(_)
            | Command::Resume(_) => false,
            Command::Select(_) => return Err(StoreFailure::InvalidPlan),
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

fn accept(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    plan: &CommitPlan,
) -> Result<Receipt> {
    accept_with_files(db, clock, request, plan, None)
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
    content_id: Option<ContentId>,
) -> Result<()> {
    if !matches!(plan.write(), Write::Dispatch(_)) {
        return Err(StoreError::InvalidPlan);
    }
    let write = CheckedWrite::new(plan, WriteAuthority::Delivery)?;
    files::check_held(db, plan.next().execution().id, manifest)?;
    crate::sources::metainfo::check_registration(db, plan.next().execution().task, content_id)?;
    write.record(db)
}

#[cfg(test)]
mod tests;
