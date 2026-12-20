//! Every stop page belongs to one sealed inventory. Validate all members
//! before the first write so a conflict can be archived without partial progress.

mod page;
mod progress;

use std::{num::NonZeroU64, ops::Range};

use ito_ports::control::{Action, Child, Outcome, Progress, Report};
use rusqlite::{Connection, params};

use super::{action::Delivery, required};
use crate::{Result, StoreError};

/// The first gap precedes any outstanding observation of a known child.
/// If the complete set drained, the transaction must have retired the binding.
pub(super) fn next_offset(
    db: &Connection,
    control_id: NonZeroU64,
    total: Option<usize>,
) -> Result<usize> {
    let Some(total) = total else {
        return Ok(0);
    };
    progress::outstanding(db, control_id, total)?.ok_or(StoreError::Corrupt)
}

pub(super) struct Page<'a> {
    action: Action,
    total: usize,
    slots: Range<usize>,
    children: Vec<&'a Child>,
}

impl<'a> Page<'a> {
    pub(super) fn verify(
        db: &Connection,
        report: &'a Report,
        delivery: &Delivery,
    ) -> Result<Option<Self>> {
        let Outcome::Stopping {
            total,
            offset,
            ref children,
        } = report.outcome
        else {
            return Ok(None);
        };
        let Some(end) = offset.checked_add(children.len()) else {
            return Ok(None);
        };
        if total == 0
            || i64::try_from(total).is_err()
            || delivery.child_count.is_some_and(|sealed| sealed != total)
            || end > total
            || (children.is_empty() && offset != 0)
        {
            return Ok(None);
        }
        let mut children = children.iter().collect::<Vec<_>>();
        children.sort_unstable_by_key(|child| child.lifetime.get());
        let page = Self {
            action: report.action,
            total,
            slots: offset..end,
            children,
        };
        Ok(page.compatible(db)?.then_some(page))
    }

    fn members(&self) -> impl Iterator<Item = (usize, &Child)> {
        self.slots.clone().zip(self.children.iter().copied())
    }

    pub(super) fn drained(&self, db: &Connection) -> Result<bool> {
        // The common case is an ordered stream. Until the last slot arrives,
        // a single index probe suffices to rule out completion.
        if !db
            .prepare_cached("SELECT 1 FROM control_children WHERE control_id=?1 AND slot=?2-1")?
            .exists(params![self.action.id, self.total])?
        {
            return Ok(false);
        }
        Ok(progress::outstanding(db, self.action.id, self.total)?.is_none())
    }

    /// The issuing delivery and the global drain check share a transaction.
    /// A count-only seal is durable even if no child has been reported yet.
    pub(super) fn save(self, db: &Connection, delivery: &Delivery) -> Result<Progress> {
        let action = self.action;
        if delivery.child_count.is_none() {
            delivery.set_state(db, action, "stopping", Some(self.total))?;
        }
        let mut write = db.prepare_cached(
            "INSERT INTO control_children(control_id,slot,lifetime,native_id,stopped,closed,detached)
             VALUES (?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(control_id,lifetime) DO UPDATE SET
                 stopped=excluded.stopped,closed=excluded.closed,detached=excluded.detached
             WHERE slot=excluded.slot AND native_id=excluded.native_id",
        )?;
        for (slot, child) in self.members() {
            required(write.execute(params![
                action.id,
                slot,
                child.lifetime.get(),
                child.native,
                child.stopped,
                child.closed,
                child.detached
            ])?)?;
        }
        if !self.drained(db)? {
            return Ok(Progress::Stopping);
        }
        required(db.execute(
            "UPDATE control_actions SET state='drained'
             WHERE control_id=?1 AND state='stopping' AND child_count=?2",
            params![action.id, self.total],
        )?)?;
        let binding = action.binding;
        required(db.execute(
            "UPDATE bindings SET active=0 WHERE execution_id=?1 AND binding_id=?2 AND active=1",
            [binding.attempt.execution.id.get(), binding.id.get()],
        )?)?;
        Ok(Progress::Drained)
    }
}
