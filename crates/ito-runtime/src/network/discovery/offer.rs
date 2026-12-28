//! The tracker interval is already booked. Offer the returned batch only
//! through the same binding and verified route.

#[cfg(test)]
mod tests;

use crate::WorkerError;
use ito_ports::{clock::MonotonicClock, network::TrackerError, store::StoreFailure};
use std::{thread, time::Duration};

const RETRY_WINDOW: Duration = Duration::from_millis(10);

pub(super) fn offer(
    clock: &dyn MonotonicClock,
    cancelled: impl Fn() -> bool,
    mut with_driver: impl FnMut(&mut dyn FnMut() -> Result<(), TrackerError>) -> Result<(), WorkerError>,
    connect: impl FnOnce() -> Result<(), TrackerError>,
) -> Result<(), WorkerError> {
    let start = clock.elapsed();
    let mut waits = [1, 2, 4].into_iter().map(Duration::from_millis);
    let mut pending = Some(connect);
    loop {
        if cancelled() {
            return Err(TrackerError::Cancelled.into());
        }
        let result = with_driver(&mut || {
            if cancelled() {
                return Err(TrackerError::Cancelled);
            }
            // A busy post-call inspection cannot authorize another send.
            let send = pending.take().ok_or(TrackerError::Cancelled)?;
            send()
        });
        if pending.is_none() || !matches!(result, Err(WorkerError::Storage(StoreFailure::Busy))) {
            return result;
        }
        if cancelled() {
            return Err(TrackerError::Cancelled.into());
        }
        let Some(wait) = waits.next() else {
            return result;
        };
        let elapsed = clock.elapsed().saturating_sub(start);
        if elapsed.saturating_add(wait) >= RETRY_WINDOW {
            return result;
        }
        // Only the original request budget survives. The next turn must
        // acquire both permits and revalidate this exact route from scratch.
        thread::sleep(wait);
        if clock.elapsed().saturating_sub(start) >= RETRY_WINDOW {
            return result;
        }
    }
}
