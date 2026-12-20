//! Identity definitions shared by command scopes and storage histories.

use core::num::NonZeroU64;

macro_rules! identity {
    ($name:ident, $description:literal) => {
        #[doc = $description]
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub struct $name(NonZeroU64);

        impl $name {
            /// Decode a positive, typed identity.
            pub const fn new(raw: u64) -> Option<Self> {
                match NonZeroU64::new(raw) {
                    Some(value) => Some(Self(value)),
                    None => None,
                }
            }

            /// Stable numeric representation.
            pub const fn get(self) -> u64 {
                self.0.get()
            }
        }
    };
}

identity!(
    ProfileId,
    "An isolated local configuration and task namespace."
);
identity!(PrincipalId, "Authenticated caller within a profile.");
identity!(
    StoreEpoch,
    "A storage history. Restore requires a fresh store epoch."
);
identity!(
    Authorization,
    "Version of the host's authorization decision."
);
identity!(OperationId, "Durable identity of an accepted operation.");

/// Profile and database history from which a host obtained its planning facts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct History {
    /// Profile that owns the task.
    pub profile: ProfileId,
    /// History in which the plan originated.
    pub epoch: StoreEpoch,
}
