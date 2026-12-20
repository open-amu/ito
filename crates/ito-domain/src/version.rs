use core::num::NonZeroU64;

/// Optimistic concurrency token supplied with user commands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ControlVersion(NonZeroU64);

impl ControlVersion {
    /// The version assigned when creation is accepted.
    pub const INITIAL: Self = Self(NonZeroU64::MIN);

    /// Decode a version supplied by a caller. Zero is never an accepted version.
    pub const fn new(value: u64) -> Option<Self> {
        match NonZeroU64::new(value) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }

    /// Numeric version of the latest accepted user intent.
    pub const fn get(self) -> u64 {
        self.0.get()
    }

    pub(crate) fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

/// Monotonic revision of the public task projection, including backend facts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Revision(NonZeroU64);

impl Revision {
    pub(crate) const INITIAL: Self = Self(NonZeroU64::MIN);
    #[cfg(test)]
    pub(crate) const MAX: Self = Self(NonZeroU64::MAX);

    /// Decode a revision carried by a durable event or receipt.
    pub const fn new(value: u64) -> Option<Self> {
        match NonZeroU64::new(value) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }

    /// Numeric revision for event ordering within this task.
    pub const fn get(self) -> u64 {
        self.0.get()
    }

    pub(crate) fn next(self) -> Option<Self> {
        self.advance_by(1)
    }

    pub(crate) fn advance_by(self, changes: u64) -> Option<Self> {
        self.0.checked_add(changes).map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_never_wrap_or_accept_zero() {
        assert_eq!(ControlVersion::new(0), None);
        assert_eq!(Revision::new(0), None);
        assert_eq!(ControlVersion(NonZeroU64::MAX).next(), None);
        assert_eq!(Revision::MAX.next(), None);
    }
}
