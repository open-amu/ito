use core::num::NonZeroU64;

use super::{Create, Pause, Remove, Resume};
use ito_domain::{ControlVersion, RequestId, Revision, TaskId};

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
    "A storage history. Restore requires a fresh epoch."
);
identity!(
    Authorization,
    "Version of the host's authorization decision."
);
identity!(OperationId, "Durable identity of an accepted operation.");

/// Trusted context attached by the authenticated host, never decoded from a command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scope {
    /// Target configuration.
    pub profile: ProfileId,
    /// Authenticated caller.
    pub principal: PrincipalId,
    /// Target database history.
    pub epoch: StoreEpoch,
    /// Grant to recheck inside the transaction.
    pub authorization: Authorization,
}

/// Profile and database history from which a host obtained its planning facts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct History {
    /// Profile that owns the task.
    pub profile: ProfileId,
    /// History in which the plan originated.
    pub epoch: StoreEpoch,
}

/// A local serial alone can be reused after restoring an older backup.
/// Keep the issuing history with the serial across every retry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowId {
    /// Database in which this window was issued.
    pub history: History,
    /// Unique window within its original history.
    pub serial: NonZeroU64,
}

impl Scope {
    /// Keep the storage identity with a background operation even when its
    /// originating user is no longer connected.
    pub fn history(self) -> History {
        History {
            profile: self.profile,
            epoch: self.epoch,
        }
    }
}

/// The entire set of business inputs covered by a request fingerprint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    /// Create a task.
    Create(Create),
    /// Request a pause.
    Pause(Pause),
    /// Request resumption of progress.
    Resume(Resume),
    /// Remove a task.
    Remove(Remove),
}

impl Command {
    /// Unique across all command kinds in this profile and principal.
    pub fn id(self) -> RequestId {
        match self {
            Self::Create(create) => create.request,
            Self::Pause(pause) => pause.request,
            Self::Resume(resume) => resume.request,
            Self::Remove(remove) => remove.request,
        }
    }
}

/// Retrying callers retain both the original window and command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    /// Current host authorization and targeted history.
    pub scope: Scope,
    /// Window assigned before the first submission.
    pub window: WindowId,
    /// Stable intent, excluding server-side routing and allocation.
    pub command: Command,
}

/// Immutable acceptance record. A receipt makes no assertion about driver completion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Receipt {
    /// Request that was accepted.
    pub request: RequestId,
    /// Original delivery window.
    pub window: WindowId,
    /// Storage history in which acceptance committed.
    pub epoch: StoreEpoch,
    /// Server-side operation identity.
    pub operation: OperationId,
    /// Task created or changed.
    pub task: TaskId,
    /// Accepted control version, even if the task has since changed.
    pub control_version: ControlVersion,
    /// Projection revision at acceptance.
    pub revision: Revision,
    /// Position of the corresponding durable event.
    pub sequence: NonZeroU64,
}
