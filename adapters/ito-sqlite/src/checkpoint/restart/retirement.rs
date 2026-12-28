//! Transfer custody independently of a seal. Preserve the last meter
//! source without granting picker reuse or inventing an answered create.

use super::{one, transfer};
use crate::{Result, StoreError};
use ito_domain::{Creation, Task};
use rusqlite::Connection;

pub(crate) fn retire(db: &Connection, previous: &Task, next: &Task) -> Result<()> {
    let old = previous.execution().id.get();
    let fresh = next.execution().id;
    if let Creation::Uncertain(attempt) = previous.creation() {
        let cancelled = db.execute(
            "UPDATE inventories SET status='cancelled'
             WHERE execution_id=?1 AND attempt=?2 AND status IN ('pending','suspended')
               AND claimed=0 AND revision<=?3 AND (status='suspended' OR revision=?3)",
            [old, attempt.get(), previous.revision().get()],
        )?;
        if cancelled != 1 {
            return Err(StoreError::StalePlan);
        }
    }
    // The immutable pointer keeps the prior choice available. Copy it at
    // dispatch only if no user choice has occupied version one by then.
    transfer(db, previous, next, || {
        one(db.execute(
            "INSERT INTO retirements(execution_id,origin,revision,control_version,intent,event_seq,
                         layout_execution,selection_execution,manifest_id,selection_version,
                         meter_execution,meter_serial)
             SELECT ?1,i.origin,t.revision,t.control_version,t.desired,t.updated_seq,
                    i.layout_execution,i.selection_execution,i.manifest_id,i.selection_version,
                    CASE WHEN t.checkpoint_serial IS NOT NULL THEN i.origin ELSE i.prior_meter END,
                    coalesce(t.checkpoint_serial,i.prior_serial)
               FROM retirement_inputs i JOIN tasks t ON t.task_id=?3
              WHERE i.origin=?2 AND i.manifest_id IS ?4",
            rusqlite::params![
                fresh.get(),
                old,
                next.execution().task.get(),
                next.latest_selection().map(|key| key.manifest_id.get())
            ],
        )?)
    })
}
