//! A host compares a desired file set with one authorized snapshot. A
//! superseded or rejected version cannot stand in for the effective one.

use super::{SqliteStore, displaced_choice, effective};
use crate::{StoreError, authority, projection};
use ito_domain::{FileId, Task, TaskId};
use ito_ports::{acceptance::Scope, store::StoreFailure};

impl SqliteStore {
    /// Read the effective or requested IDs without reserving an output or
    /// loading file contents. No result grants permission to transfer.
    pub fn requested_files(
        &self,
        scope: Scope,
        task_id: TaskId,
    ) -> Result<Option<(Task, Vec<FileId>)>, StoreFailure> {
        self.read(|db| {
            authority::check(db, scope)?;
            if !authority::owns(db, scope, task_id)? {
                return Ok(None);
            }
            let task = projection::task(db, task_id)?.ok_or(StoreError::Corrupt)?;
            let selection = if task.is_released() {
                None
            } else if let Some(status) = task.selection() {
                Some(effective(db, &task, status.key())?)
            } else {
                displaced_choice(db, &task)?
            };
            let requested = selection.map_or_else(Vec::new, |choice| choice.files().to_vec());
            Ok(Some((task, requested)))
        })
        .map_err(Into::into)
    }
}
