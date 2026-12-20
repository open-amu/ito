//! Supply wall time at the host boundary, keeping domain decisions deterministic.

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
