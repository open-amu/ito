//! Supply wall and monotonic time at the host boundary, keeping domain decisions deterministic.

use std::time::{SystemTime, UNIX_EPOCH};

use ito_ports::clock::Clock;

/// Wall clock for local request windows. If system time is unavailable,
/// new windows and fresh submissions fail closed. Replays do not require it.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs())
    }
}

/// Monotonic host clock. Create once per profile lifetime and lend the
/// same origin to every worker, including replacements within that host.
#[derive(Clone, Debug)]
pub struct ElapsedClock(std::time::Instant);

impl Default for ElapsedClock {
    fn default() -> Self {
        Self(std::time::Instant::now())
    }
}

impl ito_ports::clock::MonotonicClock for ElapsedClock {
    fn elapsed(&self) -> std::time::Duration {
        self.0.elapsed()
    }
}
