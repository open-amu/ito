//! An accepted client edit cannot race the final snapshot of a retirement.
//! The edit set only reserves keys. A revocation also invalidates a retained group.

use super::{ProfileError, Shared, StoreFailure, Task, TaskId};
use crate::PrincipalId;
use ito_domain::{Creation, Desired};
use ito_ports::recovery::RecoverySurvey;
use std::sync::{MutexGuard, PoisonError, TryLockError};

pub(crate) struct Edit<'a>(&'a Shared, TaskId);

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum RegistrationPath {
    Driver,
    SettleExit,
    Skip,
}

impl Shared {
    // A removal or pending selection can invalidate a checkpoint between
    // admission and the worker's first read. Exit proof remains independent.
    pub(crate) fn registration_path(&self, task: &Task) -> RegistrationPath {
        match task.creation() {
            Creation::Ready if task.desired() != Desired::Removed => RegistrationPath::Driver,
            Creation::Bound(..) | Creation::Uncertain(_) => {
                if self
                    .lock
                    .after_execution_exit(self.store.history(), task.execution())
                    .is_some()
                {
                    return RegistrationPath::SettleExit;
                }
                if task.desired() == Desired::Removed
                    || task.checkpoint_serial().is_none()
                    || task.confirmed_selection() != task.latest_selection()
                {
                    return RegistrationPath::Skip;
                }
                RegistrationPath::Driver
            }
            Creation::Ready
            | Creation::Superseded
            | Creation::Rejected(..)
            | Creation::Dispatching(_)
            | Creation::Quarantined { .. } => RegistrationPath::Skip,
        }
    }

    // Only non-Ready registrations can get ahead of the durable execution.
    // A failed reservation may skip an epoch but must never rewind one.
    pub(crate) fn registration(&self, task: &Task) -> Result<ito_domain::Session, ProfileError> {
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

    // At most one candidate survives between scans. A revoke serializes
    // with recording and checking its owner, never with physical work.
    // This marker can veto reuse. Only the store can authorize a write.
    fn replacement_owner(&self) -> Result<MutexGuard<'_, Option<PrincipalId>>, ProfileError> {
        self.replacement_owner
            .try_lock()
            .map_err(|error| match error {
                TryLockError::WouldBlock => StoreFailure::Busy.into(),
                TryLockError::Poisoned(_) => ProfileError::Thread,
            })
    }

    pub(crate) fn begin_replacement(&self, principal: PrincipalId) -> Result<(), ProfileError> {
        *self.replacement_owner()? = Some(principal);
        Ok(())
    }

    pub(crate) fn retains_replacement(&self, principal: PrincipalId) -> Result<bool, ProfileError> {
        Ok(*self.replacement_owner()? == Some(principal))
    }

    pub(crate) fn revoke(&self, principal: PrincipalId) -> Result<(), ProfileError> {
        let mut owner = self.replacement_owner()?;
        let result = self.store.revoke(principal).map_err(ProfileError::from);
        if *owner == Some(principal)
            && matches!(
                result,
                Ok(()) | Err(ProfileError::Storage(StoreFailure::OutcomeUnknown))
            )
        {
            *owner = None;
        }
        result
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
