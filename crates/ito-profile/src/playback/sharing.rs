//! Policy withdrawal and on-demand peer inspection both need the
//! original writer. Keep its registration through the call, never the mutex.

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

    /// The caller holds the task edit. At most one borrowed writer per
    /// task, returned on success, error or unwind before retirement.
    pub(crate) fn with_driver<T>(
        &self,
        task: TaskId,
        visit: impl FnOnce(&Driver) -> Result<T, ProfileError>,
    ) -> Result<Option<T>, ProfileError> {
        self.withdraw(task)?
            .map(|reservation| visit(&reservation.0))
            .transpose()
    }

    pub(crate) fn inhibit_sharing(
        &self,
        history: History,
        task: &Task,
    ) -> Result<(), ProfileError> {
        self.with_driver(task.execution().task, |driver| {
            let session = driver.session();
            for binding in task
                .writers()
                .bindings()
                .filter(|b| b.attempt.execution.session == session)
            {
                driver.inhibit_sharing(history, binding)?;
            }
            Ok(())
        })?;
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
