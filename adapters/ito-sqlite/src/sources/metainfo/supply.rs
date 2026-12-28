//! A legacy task has no content proof. Check the original group and
//! inherited layout, then keep the first attachment across writer changes.

use super::{Record, registration, status};
use crate::{Result, StoreError, authority, files, projection, recovery, selection};
use ito_ports::sources::{MetainfoPlan, MetainfoStatus};
use rusqlite::{Connection, OptionalExtension, params};

pub(super) fn commit(db: &Connection, plan: &MetainfoPlan, record: &Record) -> Result<()> {
    let guard = plan.write();
    let task = guard.task_id();
    let scope = guard.scope();
    authority::check(db, scope)?;
    if !authority::owns(db, scope, task)? {
        return Err(StoreError::Unauthorized);
    }
    let current = projection::task(db, task)?.ok_or(StoreError::StalePlan)?;
    let claim = projection::claim(db, current.download().output)?;
    if !plan.matches(&current, claim) {
        return Err(StoreError::StalePlan);
    }
    if !recovery::can_dispatch(db)? {
        return Err(StoreError::RecoveryRequired);
    }
    let execution = current.execution().id;
    let count = db
        .query_row(
            "SELECT file_count FROM file_manifests WHERE execution_id=?1 AND root_token=?2",
            params![execution.get(), guard.root().get().to_be_bytes()],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StoreError::Unauthorized)?;
    files::check_count(db, execution, count)?;
    selection::check_claims(db, execution)?;
    registration::manifest(db, current.execution(), Some(guard.layout()))?;
    match status(db, task)? {
        MetainfoStatus::Supplied(existing) if existing == record.content_id() => Ok(()),
        MetainfoStatus::Supplied(_) => Err(StoreError::RequestConflict),
        MetainfoStatus::Legacy => record.supply(db, task),
        MetainfoStatus::Admitted(_) | MetainfoStatus::Absent => Err(StoreError::InvalidPlan),
    }
}
