//! Policy edits never send. A physical transition requires a second seal,
//! checked against the policy under the same writer transaction.

mod policy;
mod setting;

use super::scope::current;
use crate::{Result, SqliteStore, StoreError, commit};
use ito_domain::{Binding, Task};
use ito_ports::{
    sharing::{SharingDirective, SharingStatus, SharingStore},
    store::{CommitPlan, History, StoreFailure, Write},
};
use rusqlite::Connection;
use setting::Setting;

fn status(
    db: &Connection,
    history: History,
    task: &Task,
    binding: Binding,
) -> Result<SharingStatus> {
    let mut stmt = db.prepare_cached("SELECT * FROM sharing_settings WHERE task_id=?1")?;
    let mut rows = stmt.query([task.execution().task.get()])?;
    let Some(row) = rows.next()? else {
        return Ok(SharingStatus::default());
    };
    let (setting, policy) = Setting::read(row)?;
    setting.project(policy, history, task, binding)
}

impl SharingStore for SqliteStore {
    fn sharing_status(
        &self,
        history: History,
        task: &Task,
    ) -> std::result::Result<SharingStatus, StoreFailure> {
        self.read(|db| {
            let group = current(db, history, task)?;
            status(db, history, task, group.binding)
        })
        .map_err(Into::into)
    }

    fn save_sharing(
        &self,
        history: History,
        plan: CommitPlan,
    ) -> std::result::Result<(), StoreFailure> {
        self.writer
            .transact(move |db| {
                let Write::Sharing(snapshot, directive) = plan.write() else {
                    return Err(StoreError::InvalidPlan);
                };
                let task = plan.expected().ok_or(StoreError::InvalidPlan)?;
                let group = current(db, history, task)?;
                let previous = status(db, history, task, group.binding)?;
                let (policy, enabled) = match directive {
                    SharingDirective::Configure(policy) => (policy, None),
                    SharingDirective::Authorize(policy, action) => {
                        if policy != &previous.policy || action.history() != history {
                            return Err(StoreError::StalePlan);
                        }
                        if action.binding() != group.binding
                            || action.selection() != group.choice.key()
                            || action.serial() != snapshot.serial()
                        {
                            return Err(StoreError::InvalidPlan);
                        }
                        (policy, Some(action.enabled()))
                    }
                };
                group.save(db, history, task, snapshot)?;
                Setting::issue(history, task, snapshot, policy, enabled).insert(db)?;
                commit::sharing(db, &plan)
            })
            .map_err(Into::into)
    }
}

pub(crate) fn validate_sharing(db: &Connection) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT s.*,
                x.task_id=s.task_id AND s.control_version<=t.control_version
                AND s.issued_epoch<=m.store_epoch
                AND (x.active=0 OR s.serial<=coalesce(t.checkpoint_serial,0)) AS consistent
         FROM sharing_settings s JOIN tasks t USING(task_id)
         JOIN executions x USING(execution_id) JOIN store_meta m ON m.singleton=1",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if !row.get::<_, bool>("consistent")? {
            return Err(StoreError::Corrupt);
        }
        Setting::read(row)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
