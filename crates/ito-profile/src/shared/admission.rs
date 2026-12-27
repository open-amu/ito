//! An accepted client edit cannot race the final snapshot of a retirement.
//! The set is locked only to reserve or return a key, never across I/O.

use super::{ProfileError, Shared, StoreFailure, TaskId};
use std::sync::PoisonError;

pub(crate) struct Edit<'a>(&'a Shared, TaskId);

impl Shared {
    // Only non-Ready registrations can get ahead of the durable execution.
    // A failed reservation may skip an epoch but must never rewind one.
    pub(crate) fn registration(
        &self,
        task: &super::Task,
    ) -> Result<ito_domain::Session, ProfileError> {
        let key = task.execution().task.get();
        let mut epochs = self.provisional.lock().map_err(|_| ProfileError::Thread)?;
        let session = ito_runtime::registration_session(
            self.store.history(),
            task,
            epochs.get(&key).copied(),
        )?;
        if session == task.execution().session {
            epochs.remove(&key);
        } else {
            epochs.insert(key, session.epoch);
        }
        Ok(session)
    }

    pub(crate) fn registered(&self, task_id: TaskId) -> Result<(), ProfileError> {
        self.provisional
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .remove(&task_id.get());
        Ok(())
    }

    pub(crate) fn exclusive(&self, task_id: TaskId) -> Result<Edit<'_>, ProfileError> {
        if self
            .editing
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .insert(task_id.get())
        {
            Ok(Edit(self, task_id))
        } else {
            Err(StoreFailure::Busy.into())
        }
    }
}

impl Drop for Edit<'_> {
    fn drop(&mut self) {
        self.0
            .editing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.1.get());
    }
}
