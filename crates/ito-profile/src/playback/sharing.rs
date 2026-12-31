//! A policy edit may need to close the original writer's upload gate.
//! Keep its existing registration through the call, never the mutex.

use super::{Arc, Driver, PoisonError, ProfileError, Readers, TaskId, WorkerSlot};
use crate::{History, Task};
use ito_ports::{session::DriverSession, sharing::SharingDriver};

/// At most one per live writer under the task edit reservation. Return
/// the driver before waking its owner for final drain, including on unwind.
struct Withdrawal<'a> {
    readers: &'a Readers,
    task: TaskId,
}

impl Drop for Withdrawal<'_> {
    fn drop(&mut self) {
        let mut sessions = self
            .readers
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = sessions.get_mut(&self.task.get()) {
            entry.inhibiting = false;
        }
    }
}

impl Readers {
    fn withdraw(
        &self,
        task: TaskId,
    ) -> Result<Option<(Arc<Driver>, Withdrawal<'_>)>, ProfileError> {
        let mut sessions = self.0.lock().map_err(|_| ProfileError::Thread)?;
        let Some(entry) = sessions.get_mut(&task.get()) else {
            return Ok(None);
        };
        let Some(driver) = &entry.driver else {
            return Ok(None);
        };
        if matches!(entry.worker, WorkerSlot::Stopping | WorkerSlot::Failed) {
            return Ok(None);
        }
        if entry.inhibiting {
            return Err(ProfileError::Thread);
        }
        entry.inhibiting = true;
        // Keep the pair intact so field drop order returns the driver first.
        Ok(Some((
            Arc::clone(driver),
            Withdrawal {
                readers: self,
                task,
            },
        )))
    }

    pub(crate) fn inhibit_sharing(
        &self,
        history: History,
        task: &Task,
    ) -> Result<(), ProfileError> {
        let Some(reservation) = self.withdraw(task.execution().task)? else {
            return Ok(());
        };
        let driver = &reservation.0;
        let session = driver.session();
        for binding in task
            .writers()
            .bindings()
            .filter(|b| b.attempt.execution.session == session)
        {
            driver.inhibit_sharing(history, binding)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        ShutdownState, StoreFailure,
        fixture::{add, eventually, profile},
    };
    use std::time::Duration;

    #[test]
    fn shutdown_cannot_take_the_last_registration_during_policy_withdrawal() {
        let (_sessions, _dir, host, app) = profile();
        let task = add(&app, 2).task;
        eventually(|| {
            app.task(task)
                .expect("current")
                .checkpoint_serial()
                .is_some()
        });
        let readers = &app.shared.playback;
        let guard = readers.withdraw(task).expect("registry").expect("writer");
        assert!(readers.has_sessions());
        assert_eq!(readers.stop(task), Err(StoreFailure::Busy.into()));
        assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
        drop(guard);
        assert_eq!(
            host.shutdown(Duration::from_secs(15)),
            Ok(ShutdownState::Clean)
        );
    }
}
