//! Opaque nonzero identities keep unrelated namespaces distinct.

use core::num::NonZeroU64;

// These keys are local references. They never contain raw paths, URLs or
// backend handles. A newtype per namespace also prevents swapping two IDs.
macro_rules! identifiers {
    ($(#[$doc:meta] $name:ident),+ $(,)?) => {$(
        #[$doc]
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub struct $name(NonZeroU64);

        impl $name {
            /// Construct a key, rejecting zero (no identity).
            pub const fn new(value: u64) -> Option<Self> {
                match NonZeroU64::new(value) {
                    Some(key) => Some(Self(key)),
                    None => None,
                }
            }

            /// The nonzero numeric key in this namespace.
            pub const fn get(self) -> u64 {
                self.0.get()
            }
        }
    )+};
}

identifiers! {
    /// Identity of a long-lived user intent.
    TaskId,
    /// Reference to a scoped request, independent of any allocated task.
    RequestId,
    /// Reference to an immutable, authorized source version.
    SourceId,
    /// Immutable source, name and layout mapping assigned by the host.
    ManifestId,
    /// Stable payload identity scoped to its manifest, never a driver index.
    FileId,
    /// Reference to a managed container, never an arbitrary filesystem path.
    OutputId,
    /// Identity of one execution that may own the output.
    ExecutionId,
    /// Monotonic ownership generation within a task.
    Generation,
    /// Identity of a configured backend instance.
    InstanceId,
    /// Lifetime of a backend session. Reconnecting alone does not change it.
    InstanceEpoch,
    /// Sequence of flushed observations within one execution.
    CheckpointSerial,
    /// Delivery number of a create action within its execution.
    Attempt,
    /// Internal binding lifetime, distinct from a reusable native ID.
    BindingId,
    /// Stable, sanitized driver reason for a definitive rejection.
    RejectionCode,
}

impl Generation {
    /// The original execution, before any restart handoff.
    pub const FIRST: Self = Self(NonZeroU64::MIN);
}
