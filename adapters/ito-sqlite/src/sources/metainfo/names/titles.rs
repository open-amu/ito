//! A live grant may join immutable titles to replayed revisions. Bound
//! each lookup so a long list can be cancelled between pages.

use super::title;
use crate::{Result, SqliteStore, StoreError, authority};
use ito_domain::TaskId;
use ito_ports::{acceptance::Scope, sources::TaskTitle};
use rusqlite::{OptionalExtension, params};

impl SqliteStore {
    /// One bounded page of immutable titles. A repeated task can appear at
    /// multiple revisions in replay. Return exactly one result per request.
    pub fn task_titles(&self, scope: Scope, tasks: &[TaskId]) -> Result<Vec<Option<TaskTitle>>> {
        if tasks.len() > ito_ports::watch::STATUS_ROWS {
            return Err(StoreError::OutOfRange);
        }
        self.read(|db| {
            authority::check(db, scope)?;
            let mut statement = db.prepare_cached(
                "SELECT n.title,n.title_digest FROM operations o LEFT JOIN task_titles n USING(task_id)
                 WHERE o.task_id=?1 AND o.principal_id=?2 AND o.kind='create'",
            )?;
            let mut titles = Vec::with_capacity(tasks.len());
            for task in tasks {
                let pair: (Option<String>, Option<[u8; 32]>) = statement
                    .query_row(params![task.get(), scope.principal.get()], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .optional()?
                    .ok_or(StoreError::Unauthorized)?;
                titles.push(match pair {
                    (None,None) => None,
                    (Some(value),Some(digest)) => Some(title(&value,digest)?),
                    _ => return Err(StoreError::Corrupt),
                });
            }
            Ok(titles)
        })
    }
}
