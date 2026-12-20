//! Transactional acceptance and projection changes. User command planning stays outside the writer.

mod admission;
mod allocation;
mod event;
mod receipt;
mod window;

use std::sync::Arc;

use ito_domain::{RequestId, Task, TaskId};
use ito_ports::{
    acceptance::{AcceptanceStore, Admission, Command, Receipt, Request, Scope},
    clock::Clock,
    store::{CommitPlan, StoreFailure},
};
use rusqlite::Connection;

use crate::{Result, SqliteStore, StoreError, authority, projection};

impl AcceptanceStore for SqliteStore {
    fn prepare(&self, request: Request) -> std::result::Result<Admission, StoreFailure> {
        match request.command {
            Command::Create(_) => {
                // Only the writer reserves identifiers. No read snapshot or
                // transaction survives the return to the planner.
                let clock = Arc::clone(&self.clock);
                self.writer
                    .transact(move |db| admission::prepare(db, clock.as_ref(), request))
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
        self.writer
            .transact(move |db| accept(db, clock.as_ref(), request, &plan))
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
    let expires = match admission::check(db, clock, request)? {
        admission::Decision::Replay(receipt) => return Ok(receipt),
        admission::Decision::Fresh(window) => window.expires,
    };
    admission::verify(db, request, plan)?;
    let seq = apply(db, plan)?;
    let receipt = receipt::save(db, request, plan.next(), seq, expires)?;
    event::append(db, plan, seq)?;
    Ok(receipt)
}

fn apply(db: &Connection, plan: &CommitPlan) -> Result<i64> {
    let task = plan.next();
    let current = projection::task(db, task.execution().task)?;
    let claim = projection::claim(db, task.download().output)?;
    if !plan.matches(current.as_ref(), claim) {
        return Err(StoreError::StalePlan);
    }
    if matches!(plan.write(), ito_ports::store::Write::Dispatch(_))
        && !crate::recovery::can_dispatch(db)?
    {
        return Err(StoreError::RecoveryRequired);
    }
    let seq = event::reserve(db)?;
    projection::apply(db, plan, seq)?;
    Ok(seq)
}

/// Only backup activation can place a hold. Reuse the same claim check,
/// revision guard, inventory invalidation and event path as a live transition.
pub(crate) fn restore_hold(db: &Connection, task: &Task) -> Result<()> {
    let Some(plan) = CommitPlan::restore_hold(task).map_err(|_| StoreError::OutOfRange)? else {
        return Ok(());
    };
    let seq = apply(db, &plan)?;
    event::append(db, &plan, seq)
}

/// Apply backend facts without permitting a caller to bypass command acceptance.
pub(super) fn transition(
    db: &Connection,
    plan: &CommitPlan,
    ticket: Option<crate::InventoryTicket>,
) -> Result<()> {
    use ito_ports::store::Write;
    match plan.write() {
        Write::RestoreHold
        | Write::RestoreVerified
        | Write::Release
        | Write::ObservedPause(..)
        | Write::Create(_)
        | Write::Pause(_)
        | Write::Resume(_)
        | Write::Remove(..) => {
            return Err(StoreError::InvalidPlan);
        }
        Write::NotApplied(_) if ticket.is_none() => return Err(StoreError::InvalidPlan),
        Write::Dispatch(_)
        | Write::Reconcile(_)
        | Write::Bind(_)
        | Write::Reject(_)
        | Write::NotApplied(_)
        | Write::Quarantine(_)
        | Write::HistoricalWriter(..) => {}
    }
    if let Some(ticket) = ticket {
        ticket.validate(db, plan)?;
    }
    observe(db, plan)
}

/// Internal callers establish the separate authority for a lifecycle
/// observation, release or completed restore survey before writing.
pub(crate) fn observe(db: &Connection, plan: &CommitPlan) -> Result<()> {
    let seq = apply(db, plan)?;
    event::append(db, plan, seq)
}

#[cfg(test)]
mod tests;
