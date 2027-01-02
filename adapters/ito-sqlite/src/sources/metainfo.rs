//! Metainfo follows the task across executions and survives release only
//! as replay evidence. Admission never guesses an identity from a layout.

mod names;
pub use names::TaskDetails;
pub(crate) use names::missing_names;
pub(crate) use names::validate_names;
mod record;
mod registration;
mod supply;

use crate::{Result, SqliteStore, StoreError, authority};
use ito_domain::TaskId;
use ito_ports::{
    acceptance::Scope,
    sources::{ContentId, MetainfoBytes, MetainfoPlan, MetainfoStatus, MetainfoStore},
    store::{History, StoreFailure},
};
pub(crate) use record::{Record, insert};
use rusqlite::Connection;

pub(crate) fn validate(db: &Connection) -> Result<()> {
    if db
        .prepare(
            "SELECT 1 FROM metainfo_inventory WHERE complete IS NOT 1
             UNION ALL
             SELECT 1 FROM task_metainfo m WHERE NOT EXISTS (
                 SELECT 1 FROM metainfo_inventory i WHERE i.task_id=m.task_id)",
        )?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(crate) fn status(db: &Connection, task: TaskId) -> Result<MetainfoStatus> {
    let mut query = db.prepare_cached("SELECT * FROM metainfo_inventory WHERE task_id=?1")?;
    let mut rows = query.query([task.get()])?;
    record::status(rows.next()?.ok_or(StoreError::InvalidPlan)?)
}

pub(crate) fn check_registration(
    db: &Connection,
    task: TaskId,
    content_id: Option<ContentId>,
) -> Result<()> {
    status(db, task)?
        .check_registration(content_id)
        .map_err(|_| StoreError::Unauthorized)
}

// A later one-time attachment must not change the original receipt.
pub(crate) fn check_replay(
    db: &Connection,
    task: TaskId,
    proposed: Option<ContentId>,
) -> Result<()> {
    let original = match status(db, task)? {
        MetainfoStatus::Admitted(content_id) => Some(content_id),
        MetainfoStatus::Absent | MetainfoStatus::Legacy | MetainfoStatus::Supplied(_) => None,
    };
    if original != proposed {
        return Err(StoreError::RequestConflict);
    }
    Ok(())
}

pub(crate) fn retire(db: &Connection, task: TaskId) -> Result<()> {
    names::retire(db, task)?;
    let retired = db.execute(
        "UPDATE task_metainfo SET envelope=NULL WHERE task_id=?1 AND envelope IS NOT NULL",
        [task.get()],
    )?;
    // The tombstone must not hide an envelope that was already missing.
    // Verify both the row count and the state after the release.
    let expected = match status(db, task)? {
        MetainfoStatus::Admitted(_) | MetainfoStatus::Supplied(_) => 1,
        MetainfoStatus::Absent | MetainfoStatus::Legacy => 0,
    };
    if retired != expected {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

impl MetainfoStore for SqliteStore {
    fn file_listing(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> std::result::Result<Option<ito_ports::sources::FileListing>, StoreFailure> {
        self.read(|db| names::listing(db, scope, task))
            .map_err(Into::into)
    }

    fn load_metainfo(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> std::result::Result<Option<MetainfoBytes>, StoreFailure> {
        let record = self.read(|db| {
            authority::check(db, scope)?;
            if !authority::owns(db, scope, task)? {
                return Ok(None);
            }
            record::load(db, task)
        })?;
        // Release the ordinary reader before hashing the admitted envelope.
        record.map(Record::verify).transpose().map_err(Into::into)
    }

    fn registration_metainfo(
        &self,
        history: History,
        owner: ito_domain::Execution,
    ) -> std::result::Result<Option<MetainfoBytes>, StoreFailure> {
        let record = self.read(|db| {
            registration::check_owner(db, history, owner)?;
            record::load(db, owner.task)
        })?;
        record.map(Record::verify).transpose().map_err(Into::into)
    }

    fn metainfo_status(
        &self,
        history: History,
        task: TaskId,
    ) -> std::result::Result<MetainfoStatus, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            status(db, task)
        })
        .map_err(Into::into)
    }

    fn supply_metainfo(&self, plan: MetainfoPlan) -> std::result::Result<(), StoreFailure> {
        let record = Record::new(plan.next().clone());
        self.writer
            .transact(move |db| supply::commit(db, &plan, &record))
            .map_err(Into::into)
    }
}
