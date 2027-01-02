//! A live grant may join immutable titles to replayed revisions. Bound
//! each lookup so a long list can be cancelled between pages.

use super::title;
use crate::{
    Result, SqliteStore, StoreError, authority,
    checkpoint::sharing::{host_setting, record},
};
use ito_domain::{ControlVersion, Revision, SharingEnd, TaskId};
use ito_ports::{acceptance::Scope, sharing::SharingIntent, sources::TaskTitle};
use rusqlite::{params, types::ValueRef};

/// Presentation facts applicable to a single authorized revision.
pub struct TaskDetails {
    /// Accepted title, if this task has display metadata.
    pub title: Option<TaskTitle>,
    /// No later command or writer setting can apply retroactively.
    pub intent: Option<SharingIntent>,
    /// First automatic stop, if already sealed at this revision.
    pub reached: Option<SharingEnd>,
    /// A meter may be available at the current revision. Check the
    /// original seal under a workspace permit before showing its values.
    pub has_meter: bool,
}

impl SqliteStore {
    /// One bounded page of titles and policies. A repeated task can appear at
    /// multiple revisions in replay. Return exactly one result per request.
    pub fn task_details(
        &self,
        scope: Scope,
        tasks: &[(TaskId, ControlVersion, Revision)],
    ) -> Result<Vec<TaskDetails>> {
        if tasks.len() > ito_ports::watch::STATUS_ROWS {
            return Err(StoreError::OutOfRange);
        }
        self.read(|db| {
            authority::check(db, scope)?;
            let mut statement = db.prepare_cached(
                "SELECT n.title,n.title_digest,t.control_version,t.revision,
                    EXISTS(SELECT 1 FROM sharing_intents i WHERE i.task_id=t.task_id) AS managed,
                    EXISTS(SELECT 1 FROM sharing_settings s WHERE s.task_id=t.task_id) AS configured,
                    t.checkpoint_serial IS NOT NULL OR EXISTS(
                      SELECT 1 FROM executions x JOIN required_sources s USING(execution_id)
                       WHERE x.task_id=t.task_id AND x.active=1) AS meter
                 FROM operations o JOIN tasks t USING(task_id) LEFT JOIN task_titles n USING(task_id)
                 WHERE o.task_id=?1 AND o.principal_id=?2 AND o.kind='create'",
            )?;
            let mut results = Vec::with_capacity(tasks.len());
            for &(task,version,revision) in tasks {
                let mut rows = statement.query(params![task.get(), scope.principal.get()])?;
                let row = rows.next()?.ok_or(StoreError::Unauthorized)?;
                let actual:u64=row.get("revision")?;
                if version.get()>row.get::<_,u64>("control_version")? || revision.get()>actual {
                    return Err(StoreError::StalePlan);
                }
                let current=revision.get()==actual;
                let (intent,reached)=if row.get::<_,bool>("managed")? {
                    let entry=record(db,task,version)?;
                    (entry.as_ref().map(|r|r.intent),entry.and_then(|r|r.reached(revision)))
                } else if current && row.get::<_,bool>("configured")? {
                    let host=host_setting(db,scope.history(),task,version)?;
                    ((host!=SharingIntent::default()).then_some(host),None)
                } else {
                    (None,None)
                };
                let title=match (row.get_ref("title")?, row.get_ref("title_digest")?) {
                    (ValueRef::Null, ValueRef::Null) => None,
                    _ => Some(title(row)?),
                };
                results.push(TaskDetails {title, intent, reached, has_meter: current && row.get("meter")?});
            }
            Ok(results)
        })
    }
}
