//! Coalesce only against an authorized snapshot. Before a write the
//! same comparison runs again on the writer, including the anchor.

use crate::{Result, StoreError, authority, checkpoint, projection, selection};
use ito_domain::{ControlVersion, Creation, SelectionStatus, Task};
use ito_ports::{
    acceptance::{Scope, TaskSetting},
    store::{History, StoreFailure},
};
use rusqlite::Connection;

impl crate::SqliteStore {
    /// Check whether all user commands since a worker's previous version
    /// were settings edits. This never grants a send or supersedes a seal.
    pub fn setting_edits(
        &self,
        history: History,
        task: &Task,
        previous: ControlVersion,
    ) -> std::result::Result<bool, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            let id = task.execution().task;
            if projection::task(db, id)?.as_ref() != Some(task) {
                return Err(StoreError::StalePlan);
            }
            if previous.get() >= task.control_version().get() {
                return Ok(previous == task.control_version());
            }
            // The last non-setting command bounds the entire suffix.
            // A task without any earlier receipt cannot prove continuity.
            let mut stmt = db.prepare_cached(
                "SELECT r.control_version FROM operations o LEFT JOIN receipts r
                   USING(operation_id,task_id,principal_id)
                 WHERE o.task_id=?1 AND o.kind NOT IN ('configure_sharing','configure_task')
                 ORDER BY o.operation_id DESC LIMIT 1",
            )?;
            let mut rows = stmt.query([id.get()])?;
            let last = rows.next()?.ok_or(StoreError::Corrupt)?.get::<_, u64>(0)?;
            Ok(last <= previous.get())
        })
        .map_err(Into::into)
    }

    /// Compare the effective setting with a proposed edit. A stale
    /// snapshot must be replanned even if the proposed value matches.
    pub fn setting_changes(
        &self,
        scope: Scope,
        task: &Task,
        setting: TaskSetting,
    ) -> std::result::Result<bool, StoreFailure> {
        self.read(|db| {
            authority::check(db, scope)?;
            let id = task.execution().task;
            if !authority::owns(db, scope, id)? {
                return Err(StoreError::Unauthorized);
            }
            let current = projection::task(db, id)?.ok_or(StoreError::StalePlan)?;
            if current.execution() != task.execution()
                || current.control_version() != task.control_version()
                || current.selection() != task.selection()
            {
                return Err(StoreError::StalePlan);
            }
            changes(db, scope, &current, setting)
        })
        .map_err(Into::into)
    }
}

/// The caller has checked ownership, the execution and the current version.
pub(crate) fn changes(
    db: &Connection,
    scope: Scope,
    current: &Task,
    setting: TaskSetting,
) -> Result<bool> {
    let id = current.execution().task;
    setting.check(id).map_err(|_| StoreError::InvalidPlan)?;
    let version = current.control_version();
    Ok(match setting {
        TaskSetting::Sharing(policy) => {
            checkpoint::sharing::policy(db, scope.history(), id, version)? != policy
        }
        TaskSetting::Queue(movement) => {
            projection::queue::change(db, scope, id, movement)?.is_some()
        }
        TaskSetting::Limits(limits) => super::transfer(db, id, version)?.limits != limits,
        TaskSetting::Trackers(batch) => crate::sources::tracker_batch(db, id)? != batch,
        TaskSetting::Files {
            execution,
            selection: key,
            first,
        } => {
            if current.execution().id != execution
                || current.selection().map(SelectionStatus::key) != Some(key)
            {
                return Err(StoreError::StalePlan);
            }
            if current.selection() != Some(SelectionStatus::Confirmed(key))
                && !(current.creation() == Creation::Ready && current.last_attempt().is_none())
            {
                return Err(StoreError::Busy);
            }
            first
                .files(selection::effective(db, current, key)?.files())
                .map_err(|_| StoreError::InvalidPlan)?;
            super::transfer(db, id, version)?.first != first
        }
    })
}
