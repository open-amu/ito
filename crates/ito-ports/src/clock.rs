//! Trusted time supplied by the local host.

/// Read UTC seconds without blocking. Used again at the write boundary so
/// time spent waiting in a queue cannot extend a window.
pub trait Clock {
    /// Positive seconds since the Unix epoch. Zero denotes unavailable time.
    fn now(&self) -> u64;
}

/// One monotonic time origin shared by all workers for a live session.
/// A new writer receives a new baseline. Elapsed time alone never proves
/// an uninterrupted interval of active sharing.
pub trait MonotonicClock: Sync {
    /// Read elapsed time without blocking or consulting wall time.
    fn elapsed(&self) -> core::time::Duration;
}
