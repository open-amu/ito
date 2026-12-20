//! Trusted time supplied by the local host.

/// Read UTC seconds without blocking. Used again at the write boundary so
/// time spent waiting in a queue cannot extend a window.
pub trait Clock {
    /// Positive seconds since the Unix epoch. Zero denotes unavailable time.
    fn now(&self) -> u64;
}
