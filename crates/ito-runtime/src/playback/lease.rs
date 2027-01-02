//! The worker and a detached reply must agree on the instant the guard
//! expires. A late copy cannot revive a lease the worker may have retired.

use ito_ports::{playback::PlaybackGrant, store::StoreFailure};
use std::{
    sync::{
        Mutex, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const IDLE: Duration = Duration::from_secs(30);

/// One deadline per open reader. Its charged reply can retain this time
/// after close, but only the reader holds a guard or a live grant.
pub(super) struct LeaseDeadline(Mutex<Instant>);

impl LeaseDeadline {
    pub(super) fn new(now: Instant) -> Self {
        Self(Mutex::new(now + IDLE))
    }

    pub(super) fn get(&self) -> Instant {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn renew(
        &self,
        deadline: Instant,
        grant: &Weak<PlaybackGrant>,
        cancelled: &AtomicBool,
        closing: &AtomicBool,
    ) -> Result<bool, StoreFailure> {
        let mut expires = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Recheck all signals under the same lock as the idle scan. A
        // suspended caller must not copy or renew on an obsolete decision.
        if closing.load(Ordering::Acquire) {
            return Err(StoreFailure::Closed);
        }
        if cancelled.load(Ordering::Acquire) {
            return Ok(false);
        }
        if grant.upgrade().is_none() {
            return Err(StoreFailure::StalePlan);
        }
        renew_at(&mut expires, deadline, Instant::now())?;
        Ok(true)
    }
}

fn renew_at(expires: &mut Instant, deadline: Instant, now: Instant) -> Result<(), StoreFailure> {
    if now >= *expires || now >= deadline {
        return Err(StoreFailure::RequestExpired);
    }
    *expires = now + IDLE;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successful_delivery_keeps_the_lease_for_thirty_seconds_from_each_copy_only() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut expires = LeaseDeadline::new(start).get();
        assert_eq!(expires, at(30));
        for second in [29, 58, 87] {
            assert_eq!(renew_at(&mut expires, at(120), at(second)), Ok(()));
            assert_eq!(expires, at(second + 30));
        }
        for (deadline, now) in [(88, 88), (120, 117), (120, 118)] {
            assert_eq!(
                renew_at(&mut expires, at(deadline), at(now)),
                Err(StoreFailure::RequestExpired)
            );
            assert_eq!(expires, at(117));
        }
    }
}
