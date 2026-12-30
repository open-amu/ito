//! A refusal ends one attempt. Release its edit, scheduler reservation and
//! file handles before waiting. Never replace a commit result with shutdown.

#[cfg(test)]
mod tests;

use super::{ProfileError, Shared, StoreFailure};
use ito_ports::watch::WatchStore;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

impl Shared {
    pub(crate) fn ensure_open(&self) -> Result<(), ProfileError> {
        self.check_admission()?;
        // Shutdown can release the lifetime lock while the caller is
        // checking it. That release must not turn a clean exit into failure.
        let checked = self.lock.check();
        self.check_admission()?;
        checked.map_err(|cause| self.lock_failure(cause))
    }

    pub(crate) fn check_admission(&self) -> Result<(), ProfileError> {
        if let Some(cause) = self
            .failure
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .clone()
        {
            return Err(cause);
        }
        if self.closing.load(Ordering::Acquire) {
            return Err(ProfileError::Closed);
        }
        Ok(())
    }

    pub(crate) fn call<T>(
        &self,
        attempt: impl FnMut() -> Result<T, ProfileError>,
    ) -> Result<T, ProfileError> {
        let deadline = Instant::now()
            .checked_add(self.wait_budget)
            .ok_or(StoreFailure::OutOfRange)?;
        self.call_until(deadline, attempt)
    }

    pub(crate) fn call_until<T>(
        &self,
        deadline: Instant,
        mut attempt: impl FnMut() -> Result<T, ProfileError>,
    ) -> Result<T, ProfileError> {
        retry(
            || deadline.saturating_duration_since(Instant::now()),
            |delay| {
                // Register after refusal. The attempt itself can have signalled
                // a reservation. Check admission after arming the shutdown wake.
                let ticket = self.store.register()?;
                self.check_admission()?;
                #[cfg(test)]
                {
                    let hook = self.before_retry.lock().expect("retry gate").take();
                    if let Some(hook) = hook {
                        hook();
                    }
                }
                self.store.wait(
                    ticket,
                    delay.min(deadline.saturating_duration_since(Instant::now())),
                )?;
                self.check_admission()
            },
            || {
                self.ensure_open()?;
                #[cfg(test)]
                {
                    let hook = self.after_admission.lock().expect("test gate").take();
                    if let Some(hook) = hook {
                        hook();
                    }
                }
                let result = attempt();
                // A disconnected stream also reports storage closure. Only
                // profile admission can tell the caller to shut down.
                if matches!(
                    result,
                    Err(ProfileError::Storage(
                        StoreFailure::Busy | StoreFailure::Closed
                    ))
                ) {
                    self.check_admission()?;
                }
                result
            },
        )
    }
}

// Opening an existing store uses the same refusal policy before a shared
// notification source exists. A zero budget still admits the initial call.
pub(crate) fn retry<T>(
    remaining: impl Fn() -> Duration,
    mut wait: impl FnMut(Duration) -> Result<(), ProfileError>,
    mut attempt: impl FnMut() -> Result<T, ProfileError>,
) -> Result<T, ProfileError> {
    let mut delay = Duration::from_millis(10);
    loop {
        let result = attempt();
        if !matches!(result, Err(ProfileError::Storage(StoreFailure::Busy))) {
            return result;
        }
        let left = remaining();
        if left.is_zero() {
            return result;
        }
        wait(delay.min(left))?;
        if remaining().is_zero() {
            return result;
        }
        delay = delay.saturating_mul(2).min(Duration::from_millis(50));
    }
}
