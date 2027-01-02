//! A single caller receives the terminal report and joins the coordinator.
//! The others can time out independently while that caller owns the handle.

use super::{CoordinatorState, ManagedProfile, ProfileError, ShutdownState};
use std::{
    mem,
    sync::mpsc::RecvTimeoutError,
    time::{Duration, Instant},
};

#[cfg_attr(feature = "bindings", uniffi::export)]
impl ManagedProfile {
    /// Stop admission and interrupt outstanding waits. A clean shutdown
    /// releases the store, output roots and process lock even if old clients,
    /// subscriptions and readers remain alive. Concurrent callers share
    /// the final result. On `TimedOut`, retry on this profile.
    pub fn shutdown(&self, timeout: Duration) -> Result<ShutdownState, ProfileError> {
        let started = Instant::now();
        let remaining = || timeout.saturating_sub(started.elapsed());
        self.shared.stop();
        let owner = self.coordinator.lock().map_err(|_| ProfileError::Thread)?;
        let (mut owner, _) = self
            .changed
            .wait_timeout_while(owner, remaining(), |current| {
                matches!(current, CoordinatorState::Waiting)
            })
            .map_err(|_| ProfileError::Thread)?;
        match &*owner {
            CoordinatorState::Joined(result) => {
                return result.clone().map(|()| ShutdownState::Clean);
            }
            CoordinatorState::Waiting => return Ok(ShutdownState::TimedOut),
            CoordinatorState::Running { .. } => {}
        }
        let CoordinatorState::Running { worker, finished } =
            mem::replace(&mut *owner, CoordinatorState::Waiting)
        else {
            return Err(ProfileError::Thread);
        };
        drop(owner);

        let report = match finished.recv_timeout(remaining()) {
            Ok(result) => result,
            Err(RecvTimeoutError::Disconnected) => Err(ProfileError::Thread),
            Err(RecvTimeoutError::Timeout) => {
                self.publish(CoordinatorState::Running { worker, finished })?;
                return Ok(ShutdownState::TimedOut);
            }
        };
        let result = worker.join().map_err(|_| ProfileError::Thread).and(report);
        self.publish(CoordinatorState::Joined(result.clone()))?;
        result.map(|()| ShutdownState::Clean)
    }
}

impl ManagedProfile {
    fn publish(&self, next: CoordinatorState) -> Result<(), ProfileError> {
        *self.coordinator.lock().map_err(|_| ProfileError::Thread)? = next;
        self.changed.notify_all();
        Ok(())
    }
}
