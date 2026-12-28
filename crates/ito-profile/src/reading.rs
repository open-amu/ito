//! A transient read failure gives no evidence that a live writer stopped.
//! Keep its original driver, pending controls and scan cursor until reread.

#[cfg(test)]
mod tests;

use crate::{ProfileError, Shared};
use ito_ports::store::StoreFailure;
use std::{sync::atomic::Ordering, time::Duration};

pub(crate) fn reread<T>(
    shared: &Shared,
    mut read: impl FnMut() -> Result<T, ProfileError>,
) -> Result<T, ProfileError> {
    let mut delay = Duration::from_millis(10);
    loop {
        match read() {
            Err(ProfileError::Storage(StoreFailure::Busy | StoreFailure::StalePlan))
                if !shared.abandoned.load(Ordering::Acquire) =>
            {
                std::thread::park_timeout(delay);
                delay = delay.saturating_mul(2).min(Duration::from_secs(1));
            }
            result => return result,
        }
    }
}
